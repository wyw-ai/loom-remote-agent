"""Verify OI discovery, workspace tool exposure, dispatch and image receipts."""

import base64
import hashlib
import json
import random
import struct
import threading
import time
import unittest
import zlib
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError

from harness import Instance


FILES = ["list_directory", "find_files", "search_content", "read_file",
         "write_file", "edit_file", "view_image"]
SHELL = ["exec_command", "write_stdin"]
SKILLS = ["list_skills", "read_skill"]


def source(name, instance=None):
    if instance in ("docs", "viewer"):
        app = instance
    else:
        app = "shell" if name in SHELL else "skills" if name in SKILLS else "filesystem"
        if instance in ("project-one", "project-two"):
            app = f"{app}-{instance}"
    return {"channel": "host-a", "app": app, "action": name}


def screenshot():
    # A real, poorly compressible PNG exercises the default textual context budget.
    def chunk(kind, data):
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data))
        )

    rng = random.Random(42)
    pixels = b"".join(b"\0" + rng.randbytes(960) for _ in range(260))
    header = struct.pack(">IIBBBBB", 320, 260, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(pixels))
        + chunk(b"IEND", b"")
    )


class OiPeer(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, obj, status=200):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(obj).encode())

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path.endswith("/chat/completions"):
            self.server.models.append(req)
            last = req["messages"][-1]
            if self.server.model_gate and last["role"] == "user":
                entered, release = self.server.model_gate
                self.server.model_gate = None
                entered.set()
                release.wait(10)
            function = None
            if last["role"] == "user" and isinstance(last["content"], str):
                if last["content"].startswith("use "):
                    name, args = json.loads(last["content"][4:])
                else:
                    name, args = "view_image", {}
                function = {"name": name, "arguments": json.dumps(args)}
            elif last["role"] == "tool":
                found = json.loads(last["content"])
                if isinstance(found, dict) and found.get("items") and not getattr(self.server, "search_only", False):
                    name = found["items"][0]["name"]
                    function = {"name": "code_exec", "arguments": json.dumps(
                        {"code": f"return tools.call('{name}', {{}})"})}
            if len(self.server.models)>1 and getattr(self.server, "steps", None):
                name, args = self.server.steps.pop(0)
                function = {"name":name,"arguments":json.dumps(args)}
            if function:
                msg = {
                    "role": "assistant",
                    "tool_calls": [
                        {
                            "type": "function",
                            "id": "tc-" + function["name"],
                            "function": function,
                        }
                    ],
                }
                self.reply(
                    {"choices": [{"message": msg, "finish_reason": "tool_calls"}]}
                )
            else:
                self.reply(
                    {
                        "choices": [
                            {
                                "message": {"role": "assistant", "content": "seen"},
                                "finish_reason": "stop",
                            }
                        ]
                    }
                )
            return
        self.reply({}, 404)


class NativeOiPeer(OiPeer):
    def do_GET(self):
        if self.path == "/.well-known/loom-oi":
            return self.reply({"product":"loom-oi", "protocol":"loom-oi-connect.v1", "instance_id":"ois-native"})
        if self.path != "/api/v1/consumer/instances":
            return self.reply({}, 404)
        if self.headers.get("Loom-Expected-Instance") != "ois-native":
            return self.reply({}, 409)
        if self.headers.get("Authorization") != "Bearer consumer":
            return self.reply({}, 403)
        if self.server.fail_directory:
            return self.reply({}, 503)
        rows = []
        for key, names in self.server.instances.items():
            row = {"id": key, "host": "mac", "channel":"host-a", "ready":key != self.server.offline,
                   "actions":[{"name":name,"inputSchema":{"type":"object"},"host":"mac",
                               "source":source(name,key)} for name in names]}
            if key in ("docs", "viewer"):
                row["app"] = key
                for op in row["actions"]:
                    op["host_name"] = "Lab desktop"
            else:
                project = key.removeprefix("project-")
                row.update(revision="rev1", metadata={
                    "workspace_id":project, "alias":project, "manager_ref":"host-manager",
                    "binding_revision":"rev1", "capabilities":["loom.workspace.v1"],
                })
            rows.append(row)
        if self.server.hold_directory and not self.server.snapshot_captured.is_set():
            self.server.snapshot_captured.set()
            self.server.release_snapshot.wait(12)
        self.reply({"instance_id":"ois-native", "instances":rows, "requires_pairing":False})

    def do_POST(self):
        if self.path.endswith("/chat/completions"):
            return super().do_POST()
        if self.path != "/api/v1/exec":
            return self.reply({}, 404)
        if self.headers.get("Authorization") != "Bearer consumer":
            return self.reply({}, 403)
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.headers.get("Loom-Expected-Instance"), body))
        ref = body["instance_ref"]
        if ref.startswith("project-"):
            return self.reply({"call_id":"oi-" + ref, "result":{"project":ref, "action":body["action"]}})
        if self.server.tool_error:
            self.reply(self.server.tool_error, 409)
            return
        self.reply({"call_id": "http-42", "result_format": "content.v1", "result": {
            "content": [{"type": "image", "mimeType": "image/png", "data": self.server.image}],
            "structuredContent": {"kind": "preview"},
        }})


class DocumentationPeer(NativeOiPeer):
    """A documentation directory and a scripted model on the loopback fixture."""

    def reply(self, obj, status=200):
        if "instances" in obj and getattr(self.server, "topics", None) is not None:
            obj["documentation"] = {"version": 1, "topics": self.server.topics}
            self.server.directory_reads = getattr(self.server, "directory_reads", 0) + 1
        return super().reply(obj, status)

    def do_POST(self):
        if self.path.endswith("/chat/completions"):
            model = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            self.server.models.append(model)
            message = {"role": "assistant", "content": "done"}
            if self.server.steps:
                name, args = self.server.steps.pop(0)
                message = {"role": "assistant", "tool_calls": [{
                    "type": "function", "id": f"call-{len(self.server.models)}",
                    "function": {"name": name, "arguments": json.dumps(args)},
                }]}
            reason = "tool_calls" if "tool_calls" in message else "stop"
            return self.reply({"choices": [{"message": message, "finish_reason": reason}]})
        if self.path != "/api/v1/consumer/docs":
            return super().do_POST()
        if (self.headers.get("Authorization") != "Bearer consumer"
                or self.headers.get("Loom-Expected-Instance") != "ois-native"):
            return self.reply({}, 403)
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.reads.append(request)
        if request.get("app") == "oi" and request.get("doc") == "app-development":
            return self.reply({"items": [{"app": "oi", "doc": "app-development",
                                          "title": "OIApp 开发指南", "text": "Use app.yaml and worker.py."}]})
        if request.get("target") and request["scope"][0].get("static_only"):
            return self.reply({"items": [{"app": "docs", "doc": "intro", "target": "docs",
                                          "title": "Public guide", "text": "Getting started"}]})
        return self.reply({"items": [{"app": "atlas", "doc": "spec", "title": "Fixture",
                                      "text": "body only from POST"}], "cursor": "next-page"})


class InternalTools(unittest.TestCase):
    def start_peer(self, handler=NativeOiPeer):
        peer = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.addCleanup(peer.server_close)
        self.addCleanup(peer.shutdown)
        threading.Thread(target=peer.serve_forever, daemon=True).start()
        peer.instances = {"workbench": ["view_image"], "other": ["read_file"]}
        peer.search_only = True
        peer.models, peer.calls = [], []
        peer.model_gate = None
        peer.offline, peer.fail_directory = None, False
        peer.tool_error = None
        peer.hold_directory = False
        peer.snapshot_captured, peer.release_snapshot = (
            threading.Event(),
            threading.Event(),
        )
        peer.image = base64.b64encode(screenshot()).decode()
        base = f"http://127.0.0.1:{peer.server_port}"
        env = {
            "LOOM_OI_LOCAL_URL": base,
            "LOOM_OI_LOCAL_INSTANCE_ID": "ois-native",
            "LOOM_OI_LOCAL_WORKSPACE_TOKEN": "consumer",
            "LOOM_OI_LOCAL_OWNER": "qa",
            "LOOM_MODEL_ROUTES": json.dumps(
                {"vision": {"base_url": base, "model": "fixture", "images": True}}
            ),
        }
        return peer, base, env

    def connection(self, app):
        def admin(method, path, body=None):
            return app.api(method, path, body, token="admin-token")
        plugin, = [p for p in admin("GET", "plugins") if p["package"] == "internal-tools"]
        key = plugin["id"]
        admin("PATCH", "settings/" + key, {"auto_sync_instances":False})
        # A startup poll may already be queued when auto-sync is disabled.
        # Retry only a superseded setup read, never other conflicts or a Run.
        try:
            status = admin("POST", f"plugins/{key}/refresh", {})
        except HTTPError as err:
            with err:
                if err.code != 409 or b"stale OI discovery" not in err.read():
                    raise
            status = admin("POST", f"plugins/{key}/refresh", {})
        self.assertTrue(status["healthy"])
        return key, admin

    def choices(self, admin, agent):
        admin("POST", "agents", {"id":agent})
        rows = admin("GET", f"agents/{agent}/capabilities?all=true")
        return {item["instance_ref"]:{"ref":item["ref"]} for item in rows}

    def test_oi_docs_blank_agent_first_request_discovery_and_read(self):
        peer, _, env = self.start_peer(DocumentationPeer)
        peer.instances = {}
        peer.reads = []
        peer.topics = [
            {"app": "atlas", "doc": "spec", "title": "格式规范",
             "summary": "record layout", "keywords": ["Crystal Pack"]},
            {"app": "hidden", "doc": "private", "title": "Hidden Guide",
             "target": "absent", "keywords": ["Crystal Pack"]},
        ]
        with Instance(env) as app:
            key, admin = self.connection(app)
            app.api("POST", "agents", {"id": "blank"})
            sid = app.api("POST", "sessions", {"agent_id": "blank"})["id"]
            before = peer.directory_reads
            read = {"app": "atlas", "doc": "spec", "connection": key}
            peer.steps = [("remote_agent_inspect", {"resource":"capability", "view":"discover", "query": "crystalpack"}),
                          ("search_tools", {"query": "crystalpack"}), ("oi_docs", read)]
            rid = app.send(sid, "如何使用 Crystal-Pack 编写记录？")["run_id"]
            self.assertEqual(app.wait(rid, timeout=15)["status"], "completed")
            schemas = {x["function"]["name"]: x["function"] for x in peer.models[0]["tools"]}
            self.assertIn("格式规范", schemas["oi_docs"]["description"])
            self.assertNotIn("scope", schemas["oi_docs"]["parameters"]["properties"])
            self.assertNotIn("Hidden Guide", str(peer.models))
            self.assertNotIn("body only from POST", str(peer.models[0]))
            self.assertNotIn("格式规范", str(peer.models[1]["tools"]))
            discover, search, docs = app.api("GET", f"runs/{rid}/tool-calls")
            for lookup in [discover, search]:
                self.assertEqual(lookup["result"]["items"], [])
                self.assertEqual(lookup["result"]["documentation"], {
                    "tool": "oi_docs", "topics": [dict(read, title="格式规范")]})
            self.assertEqual(docs["result"]["items"][0]["connection"], key)
            self.assertEqual(docs["result"]["cursor"], "next-page")
            self.assertEqual(peer.reads, [{"app": "atlas", "doc": "spec", "scope": []}])
            self.assertEqual(peer.directory_reads, before)
            self.assertFalse(peer.calls)
            # The management API must use the same identity and host-generated scope.
            api = "agents/blank/docs"
            app.api("POST", api, {**read, "session_id": sid, "cursor": "next-page"})
            self.assertEqual(peer.reads[-1]["cursor"], "next-page")
            self.assertEqual(peer.reads[-1]["scope"], [])
            for request in [{"scope": []}, {"target": "absent"}]:
                with self.assertRaises(HTTPError) as denied:
                    app.api("POST", api, request)
                denied.exception.close()
            self.assertEqual(len(peer.reads), 2)
            peer.topics = None
            admin("POST", f"plugins/{key}/refresh", {})
            self.assertNotIn("oi.docs", {t["id"] for t in app.api("GET", "agents/blank/tools")})

    def test_oi_docs_existing_custom_agent_picks_up_platform_with_basic_tools(self):
        peer, _, env = self.start_peer(DocumentationPeer)
        peer.instances = {"docs": ["lookup"]}
        peer.reads = []
        with Instance(env) as app:
            key, admin = self.connection(app)
            agent = app.api("POST", "agents", {"id": "custom", "tools": []})
            self.assertEqual(agent["capability_mode"], "custom")
            sid = app.api("POST", "sessions", {"agent_id": "custom"})["id"]
            before = {t["id"] for t in app.api("GET", "agents/custom/tools")}
            self.assertTrue({"remote_agent.inspect", "remote_agent.access", "write_note"}.issubset(before))
            self.assertTrue(before.isdisjoint({"oi.docs", "discover_capabilities",
                                                "select_capabilities", "request_access"}))

            # An existing Agent and Session should pick up the platform guide on sync.
            peer.topics = [
                {"app": "oi", "doc": "app-development", "title": "OIApp 开发指南",
                 "keywords": ["OIApp"]},
                {"app": "docs", "doc": "intro", "title": "Hidden OIApp guide",
                 "target": "docs", "keywords": ["OIApp"]},
            ]
            admin("POST", f"plugins/{key}/refresh", {})
            after = {t["id"] for t in app.api("GET", "agents/custom/tools")}
            self.assertEqual(after, before | {"oi.docs"})
            read = {"app": "oi", "doc": "app-development", "connection": key}
            peer.steps = [("oi_docs", read)]
            rid = app.send(sid, "你知道怎么开发一个 OIApp 吗？")["run_id"]
            self.assertEqual(app.wait(rid, timeout=15)["status"], "completed")
            schemas = {t["function"]["name"]: t["function"] for t in peer.models[0]["tools"]}
            self.assertIn("OIApp 开发指南", schemas["oi_docs"]["description"])
            self.assertNotIn("Hidden OIApp guide", str(peer.models))
            call, = app.api("GET", f"runs/{rid}/tool-calls")
            self.assertEqual(call["result"]["items"][0]["text"], "Use app.yaml and worker.py.")
            api = "agents/custom/docs"
            self.assertEqual(app.api("POST", api, {**read, "session_id": sid}), call["result"])
            with self.assertRaises(HTTPError) as denied:
                app.api("POST", api, {"session_id": sid, "target": "docs", "doc": "intro"})
            self.assertEqual(denied.exception.code, 403)
            denied.exception.close()
            self.assertEqual(peer.reads, [{"app": "oi", "doc": "app-development", "scope": []}] * 2)
            self.assertFalse(peer.calls)

    def test_oi_docs_public_guide_does_not_uncover_operations_or_grant_access(self):
        peer, _, env = self.start_peer(DocumentationPeer)
        peer.instances = {"docs": ["lookup", "publish"], "viewer": ["open"]}
        peer.reads = []
        peer.topics = [
            {"app": "docs", "doc": "intro", "title": "Public guide", "target": "docs"},
            {"app": "docs", "doc": "locked", "title": "Restricted guide",
             "target": "docs", "actions": ["publish"]},
            {"app": "docs", "doc": "live", "title": "Live guide",
             "target": "docs", "action": "lookup"},
            {"app": "viewer", "doc": "lookup", "title": "Other guide",
             "target": "viewer", "actions": ["open"]},
        ]
        with Instance(env) as app:
            _, admin = self.connection(app)
            app.api("POST", "agents", {"id": "newcomer"})
            sid = app.api("POST", "sessions", {"agent_id": "newcomer"})["id"]
            read = {"app": "docs", "doc": "intro", "target": "docs"}
            peer.steps = [("remote_agent_inspect", {"resource":"capability", "view":"discover", "query": "guide"}), ("oi_docs", read)]
            rid = app.send(sid, "Public guide")["run_id"]
            self.assertEqual(app.wait(rid, timeout=25)["status"], "completed")
            self.assertIn("Public guide", str(peer.models[0]["tools"]))
            for private in ["Live guide", "Restricted guide", "Other guide", "docs_lookup"]:
                self.assertNotIn(private, str(peer.models))
            discover, docs = app.api("GET", f"runs/{rid}/tool-calls")
            self.assertEqual(discover["result"]["items"], [])
            intro, = discover["result"]["documentation"]["topics"]
            self.assertEqual(intro["access"], "documentation_only")
            self.assertNotIn("refresh", discover["result"]["next"])
            self.assertEqual(docs["result"]["items"][0]["access"], "documentation_only")
            self.assertEqual(peer.reads[-1], {**read, "scope": [
                {"instance_ref": "docs", "actions": [], "static_only": True}]})
            self.assertEqual(app.api("GET", "agents/newcomer/capabilities"), [])
            fixed = app.api("POST", "sessions", {"agent_id": "newcomer", "selection": []})["id"]
            app.api("POST", "agents/newcomer/docs", {"session_id": fixed})
            self.assertEqual(peer.reads[-1]["scope"], [])
            admin("PATCH", "agents/newcomer", {"allowed_selection": []})
            app.api("POST", "agents/newcomer/docs", {})
            self.assertEqual(peer.reads[-1]["scope"], [])
            self.assertFalse(peer.calls)

    def test_oi_docs_static_visibility_dynamic_scope_and_session_revocation(self):
        peer, _, env = self.start_peer(DocumentationPeer)
        peer.instances = {"docs": ["lookup", "publish"], "viewer": ["open"]}
        peer.reads = []
        peer.topics = [
            {"app": "atlas", "doc": "spec", "title": "Atlas", "keywords": ["fixture"]},
            {"app": "docs", "doc": "static", "title": "Visible static",
             "target": "docs", "keywords": ["fixture"]},
            {"app": "docs", "doc": "live", "title": "Live reference",
             "target": "docs", "action": "lookup", "keywords": ["fixture"]},
            {"app": "docs", "doc": "locked", "title": "Restricted reference",
             "target": "docs", "action": "publish", "keywords": ["fixture"]},
            {"app": "docs", "doc": "restricted", "title": "Restricted static",
             "target": "docs", "actions": ["publish"], "keywords": ["fixture"]},
        ]
        with Instance(env) as app:
            key, admin = self.connection(app)
            choice = self.choices(admin, "reader")["docs"]
            selected = [{**choice, "actions": ["lookup"]}]
            admin("PATCH", "agents/reader", {"allowed_selection": selected,
                                            "default_selection": []})
            api = "agents/reader/docs"
            app.api("POST", api, {})
            self.assertEqual(peer.reads[-1]["scope"], [{"instance_ref": "docs", "actions": [],
                                                        "visible_actions": ["lookup"]}])
            sid = app.api("POST", "sessions", {"agent_id": "reader", "selection": selected})["id"]
            peer.steps = [("oi_docs", {"app": "docs", "doc": "live", "target": "docs",
                                       "connection": key})]
            rid = app.send(sid, "Explain the fixture.")["run_id"]
            self.assertEqual(app.wait(rid, timeout=15)["status"], "completed")
            first = str(peer.models[0]["tools"])
            self.assertIn("Live reference", first)
            self.assertIn("Visible static", first)
            self.assertNotIn("Restricted reference", first)
            self.assertNotIn("Restricted static", first)
            self.assertEqual(peer.reads[-1], {"app": "docs", "doc": "live", "target": "docs",
                "scope": [{"instance_ref": "docs", "actions": ["lookup"], "visible_actions": ["lookup"]}]})
            admin("PATCH", "agents/reader", {"allowed_selection": []})
            app.api("POST", api, {"session_id": sid})
            self.assertEqual(peer.reads[-1]["scope"], [])
            app.api("POST", "agents", {"id": "other"}, token="other-token")
            with self.assertRaises(HTTPError) as denied:
                app.api("POST", "agents/other/docs", {}, token="other-token")
            denied.exception.close()
            self.assertFalse(peer.calls)

    def test_http_catalog_and_dispatch_keep_source_and_receipt_without_mcp(self):
        peer, base, env = self.start_peer()
        with Instance(env) as app:
            _, admin = self.connection(app)
            items = self.choices(admin, "native")
            selected = [items["workbench"]]
            admin("PATCH", "agents/native", {"allowed_selection":selected, "default_selection":selected})

            def invoke():
                sid = app.api("POST", "sessions", {"agent_id": "native"})["id"]
                rid = app.send(sid, "Read the image")["run_id"]
                self.assertEqual(app.wait(rid)["status"], "completed")
                return app.api("GET", f"runs/{rid}/tool-calls")[-1]
            call = invoke()
            self.assertEqual(peer.calls, [("ois-native", {"instance_ref": "workbench", "action": "view_image", "expected_revision":"rev1",
                             "arguments": {}, "expected_source": source("view_image")})])
            self.assertEqual(call["binding"]["transport"], "http")
            self.assertEqual(call["oi_call_id"], "http-42")
            self.assertEqual(call["result"]["content"][0]["data"], peer.image)
            peer.tool_error = {"call_id": "http-error", "error": {"code": "BINDING_CHANGED", "message": "source changed"}}
            failed = invoke()
            self.assertEqual((failed["status"], failed["oi_call_id"]), ("failed", "http-error"))
            peer.tool_error = {"call_id": "uncertain-42", "error": {"code": "CALL_RESULT_UNKNOWN",
                               "message": "worker disconnected after accepting call"}}
            sid = app.api("POST", "sessions", {"agent_id": "native"})["id"]
            rid = app.send(sid, "Read the image")["run_id"]
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                calls = app.api("GET", f"runs/{rid}/tool-calls")
                if any(c.get("oi_call_id") == "uncertain-42" and c["status"] == "unknown" for c in calls):
                    break
                time.sleep(0.08)
            else:
                self.fail("unknown HTTP outcome was recorded as terminal or lost its OI call ID")
            self.assertEqual(len(peer.calls), 3)

    def test_fixed_session_keeps_management_without_activating_an_unselected_action(self):
        peer, _, env = self.start_peer()
        peer.instances = {"docs": ["lookup", "publish"]}
        with Instance(env) as app:
            _, admin = self.connection(app)
            selected = self.choices(admin, "reader")["docs"]
            allowed = {**selected, "actions": ["lookup", "publish"]}
            admin("PATCH", "agents/reader", {"allowed_selection": [allowed], "default_selection": []})
            fixed = [{**selected, "actions": ["lookup"]}]
            sid = app.api("POST", "sessions", {"agent_id": "reader", "selection": fixed})["id"]
            acquire = {**selected, "actions": ["publish"], "reason": "publish the draft"}
            rid = app.send(sid, "use " + json.dumps(["remote_agent_access", acquire]))["run_id"]
            self.assertEqual(app.wait(rid)["status"], "completed")
            names = {t["function"]["name"] for t in peer.models[0]["tools"]}
            self.assertIn("remote_agent_inspect", names)
            self.assertIn("remote_agent_access", names)
            call, = app.api("GET", f"runs/{rid}/tool-calls")
            # Local permissions remain available, but the pinned external set cannot grow.
            self.assertEqual(call["tool_id"], "remote_agent.access")
            self.assertEqual(call["status"], "failed")
            self.assertEqual(app.api("GET", "sessions/" + sid)["selection"], fixed)
            permissions = admin("GET", "agents/reader/access")["items"]
            self.assertFalse(any(row.get("pending") for row in permissions))
            self.assertFalse(peer.calls)

    def test_paired_discovery_persistent_permission_then_execution_review(self):
        peer, _, env = self.start_peer()
        peer.instances = {"docs":["lookup","publish"], "hidden":["read_file"]}
        conn = "oi-" + hashlib.sha256(b"ois-native").hexdigest()[:16]
        env["LOOM_AGENT_DEFAULTS_JSON"] = json.dumps({
            "qa":{"discover_connections":[conn],"require_approval":True}
        })
        with Instance(env) as app:
            key, admin = self.connection(app)
            self.assertEqual(key, conn)
            choices = self.choices(admin, "newcomer")
            admin("PATCH", "agents/newcomer", {"allowed_selection":[], "default_selection":[]})
            self.assertFalse(app.api("GET","agents/newcomer/capabilities"))
            sid = app.api("POST", "sessions", {"agent_id":"newcomer"})["id"]
            peer.steps = [
                ("remote_agent_access", {**choices["docs"],"actions":["lookup"],"reason":"check one item"}),
                ("docs_lookup", {"n":7}),
                ("refresh_context", {"scopes":["tools"]}),
                ("remote_agent_inspect", {"resource":"capability", "view":"discover", "connection":key,"host":"mac","query":"viewer"}),
            ]
            rid = app.send(sid, 'use ["remote_agent_inspect",{"resource":"capability","view":"discover","query":"missing"}]')["run_id"]
            def pending():
                self.assertEqual(app.wait(rid, ("waiting","completed","failed"))["status"], "waiting")
                calls = app.api("GET", "runs/" + rid + "/tool-calls")
                call, = [c for c in calls if c["status"] == "awaiting_approval"]
                return calls, call
            calls, grant = pending()
            visible, = calls[0]["result"]["visible"]["items"]
            self.assertEqual(visible["connection"], key)
            self.assertEqual(visible["ref"], choices["docs"]["ref"])
            self.assertEqual({a["id"] for a in visible["actions"]}, {"lookup","publish"})
            self.assertTrue(all(a["status"]=="ask" and not a["active"] and a["requires_approval"]
                                for a in visible["actions"]))
            self.assertEqual(grant["tool_id"], "remote_agent.access")
            self.assertFalse(peer.calls)
            path = "tool-calls/" + grant["id"] + "/approval"
            body = {"allow":True,"arguments":grant["arguments"]}
            with self.assertRaises(HTTPError) as denied:
                app.api("POST",path,body,token="approve-token",key="ordinary")
            self.assertEqual(denied.exception.code,403)
            denied.exception.close()
            app.api("POST",path,body,token="admin-token",key="tool-grant")
            _, action = pending()
            self.assertEqual(action["arguments"], {"n":7})
            self.assertFalse(peer.calls)
            # A second publication arrives after the first access grant.
            # Refresh in the same Run can discover it, never inherit rights to it.
            peer.instances["viewer"] = ["show"]
            app.api("POST","tool-calls/" + action["id"] + "/approval",
                    {"allow":True,"arguments":action["arguments"]},token="approve-token",key="op")
            self.assertEqual(app.wait(rid)["status"],"completed")
            self.assertEqual(len(peer.calls),1)
            self.assertEqual(peer.calls[0][1]["arguments"], {"n":7})
            calls = app.api("GET", "runs/" + rid + "/tool-calls")
            self.assertEqual([x["status"] for x in calls], ["completed"]*5)
            published, = calls[-1]["result"]["items"]
            self.assertEqual(published["app"], "viewer")
            self.assertEqual(published["actions"][0]["status"], "ask")
            # The approved tool can be mounted in another session. A different
            # member still needs consent and the host still reviews execution.
            sid = app.api("POST", "sessions", {"agent_id":"newcomer"})["id"]
            peer.steps = []
            peer.search_only = True
            rid = app.send(sid, 'use ["remote_agent_inspect",{"resource":"capability","view":"discover","query":"docs"}]')["run_id"]
            self.assertEqual(app.wait(rid)["status"], "completed")
            discovered, = app.api("GET", f"runs/{rid}/tool-calls")
            row, = discovered["result"]["items"]
            self.assertEqual({a["id"]:a["status"] for a in row["actions"]},
                             {"lookup":"allow", "publish":"ask"})
            peer.models.clear()
            peer.steps = [("docs_lookup", {"n":9})]
            lookup = {**choices["docs"], "actions":["lookup"]}
            rid = app.send(sid, "use " + json.dumps(["remote_agent_access", lookup]))["run_id"]
            _, action = pending()
            self.assertTrue(action["tool_id"].endswith(".lookup"))
            self.assertEqual(action["arguments"], {"n":9})
            app.api("POST", f"tool-calls/{action['id']}/approval",
                    {"allow":True, "arguments":action["arguments"]}, token="approve-token", key="op-again")
            self.assertEqual(app.wait(rid)["status"], "completed")
            self.assertEqual([call[1]["arguments"] for call in peer.calls], [{"n":7}, {"n":9}])

    def test_run_activation_keeps_new_app_signatures_when_the_fourth_action_is_selected(self):
        peer, _, env = self.start_peer()
        peer.instances = {"docs": ["lookup", "publish", "review", "update", "delete"]}
        conn = "oi-" + hashlib.sha256(b"ois-native").hexdigest()[:16]
        env["LOOM_AGENT_DEFAULTS_JSON"] = json.dumps({
            "qa": {"discover_connections": [conn], "require_approval": True}
        })
        with Instance(env) as app:
            _, admin = self.connection(app)
            for review in (True, False):
                peer.models.clear()
                peer.calls.clear()
                agent = "reviewed" if review else "selected"
                choice = self.choices(admin, agent)["docs"]
                first, added = ["lookup", "publish", "review"], ["update"]
                allowed = first if review else first + added
                admin("PATCH", f"agents/{agent}", {
                    "allowed_selection": [{**choice, "actions": allowed}], "default_selection": [],
                })
                sid = app.api("POST", "sessions", {"agent_id":agent})["id"]
                request = {**choice, "actions": added}
                if review:
                    request["reason"] = "edit document"
                arguments = {"ref": "draft", "changes": {"title": "published"}}
                peer.steps = [("remote_agent_access", request), ("docs_update", arguments)]
                start = json.dumps(["remote_agent_access", {**choice, "actions": first}])
                rid = app.send(sid, "use " + start)["run_id"]

                def pending():
                    self.assertEqual(app.wait(rid, ("waiting", "completed", "failed"))["status"], "waiting")
                    calls = app.api("GET", f"runs/{rid}/tool-calls")
                    self.assertEqual(calls[-1]["status"], "awaiting_approval")
                    return calls[-1]

                if review:
                    grant = pending()
                    self.assertEqual(grant["tool_id"], "remote_agent.access")
                    app.api("POST", f"tool-calls/{grant['id']}/approval",
                            {"allow":True, "arguments":grant["arguments"]}, token="admin-token", key="grant")
                action = pending()
                self.assertEqual(action["arguments"], arguments)
                self.assertTrue(action["tool_id"].endswith(".update"))
                self.assertFalse(peer.calls)
                signatures = [{t["function"]["name"] for t in row["tools"]
                               if t["function"]["name"].startswith("docs_")} for row in peer.models]
                self.assertEqual(signatures, [set(), {"docs_lookup", "docs_publish", "docs_review"},
                                               {"docs_lookup", "docs_publish", "docs_review", "docs_update"}])
                app.api("POST", f"tool-calls/{action['id']}/approval",
                        {"allow":True, "arguments":arguments}, token="approve-token", key="execute-" + agent)
                self.assertEqual(app.wait(rid)["status"], "completed")
                self.assertEqual([call[1]["arguments"] for call in peer.calls], [arguments])
                self.assertEqual(app.api("GET", f"sessions/{sid}")["selection"], [])

    def test_discovery_requires_configured_connection_and_honors_narrower_rule(self):
        peer, _, env = self.start_peer()
        peer.instances = {"docs":["lookup","publish"], "hidden":["read_file"]}
        with Instance(env) as app:
            key, admin = self.connection(app)
            choices = self.choices(admin, "newcomer")
            admin("PATCH", "agents/newcomer", {"allowed_selection":[], "default_selection":[]})
            sid = app.api("POST", "sessions", {"agent_id":"newcomer"})["id"]
            def discover():
                rid = app.send(sid, 'use ["remote_agent_inspect",{"resource":"capability","view":"discover"}]')["run_id"]
                self.assertEqual(app.wait(rid)["status"],"completed")
                call, = app.api("GET", "runs/" + rid + "/tool-calls")
                return call["result"]["items"]
            self.assertFalse(discover())
            for conn in ["another",key]:
                app.stop()
                policy = {"discover_connections":[conn],"require_approval":True}
                if conn == key:
                    policy["discover"] = [{**choices["docs"],"actions":["lookup"]}]
                app.env["LOOM_AGENT_DEFAULTS_JSON"] = json.dumps({"qa":policy})
                app.start()
                if conn != key:
                    self.assertFalse(discover())
                else:
                    row, = discover()
                    self.assertEqual(row["app"],"docs")
                    self.assertEqual([a["id"] for a in row["actions"]],["lookup"])
                    self.assertEqual(row["actions"][0]["status"],"ask")
            self.assertFalse(peer.calls)

    def test_ordinary_remote_app_without_executor_needs_a_new_approval_per_call(self):
        peer, _, env = self.start_peer()
        peer.instances = {"docs": ["lookup", "publish"], "hidden": ["read_file"]}
        env["LOOM_AGENT_DEFAULTS_JSON"] = json.dumps({"qa": {"require_approval": True}})
        with Instance(env) as app:
            _, admin = self.connection(app)
            choices = self.choices(admin, "reviewed")
            allowed = [{**choices["docs"], "actions": ["lookup"]}]
            admin("PATCH", "agents/reviewed", {
                "allowed_selection": allowed, "default_selection": allowed,
            })
            row, = app.api("GET", "agents/reviewed/capabilities")
            op, = row["actions"]
            self.assertTrue(op["requires_approval"])
            sid = app.api("POST", "sessions", {"agent_id": "reviewed"})["id"]

            def invoke(name, args):
                return app.send(sid, "use " + json.dumps([name, args]))["run_id"]

            rid = invoke("remote_agent_inspect", {"resource":"capability", "view":"discover", "query":"missing"})
            self.assertEqual(app.wait(rid)["status"], "completed")
            call, = app.api("GET", "runs/" + rid + "/tool-calls")
            self.assertEqual(call["result"]["status"], "no_matching_capability")
            self.assertNotIn("installation", call["result"])
            visible, = call["result"]["visible"]["items"]
            self.assertEqual(visible["actions"], [
                {"id":"lookup","status":"allow","active":True,"requires_approval":True}
            ])
            self.assertNotIn("hidden", str(call["result"]))
            self.assertNotIn("use a shell", str(call["result"]))
            for field in ["host", "connection"]:
                rid = invoke("remote_agent_inspect", {"resource":"capability", "view":"discover", field:"other", "query":"docs"})
                self.assertEqual(app.wait(rid)["status"], "completed")
                scoped, = app.api("GET", "runs/" + rid + "/tool-calls")
                self.assertEqual(scoped["result"]["status"], "no_visible_target")
                self.assertNotIn("visible", scoped["result"])
                self.assertNotIn("docs", str(scoped["result"]))
            rid = invoke("remote_agent_inspect", {"resource":"capability", "view":"discover", "host":"Lab desktop"})
            self.assertEqual(app.wait(rid)["status"], "completed")
            miss, = app.api("GET","runs/" + rid + "/tool-calls")
            self.assertEqual(miss["result"]["status"], "no_visible_target")
            self.assertEqual(miss["result"]["items"], [])
            self.assertEqual(miss["result"]["retry_with"], {"host":"mac","connection":visible["connection"]})
            self.assertNotIn("installation", miss["result"])
            for index, allow in enumerate([True, False]):
                rid = invoke("docs_lookup", {"n":index})
                self.assertEqual(app.wait(rid, ("waiting","completed","failed"))["status"], "waiting")
                pending, = app.api("GET", "runs/" + rid + "/tool-calls")
                self.assertEqual(pending["status"], "awaiting_approval")
                self.assertEqual(len(peer.calls), index)
                path = "tool-calls/" + pending["id"] + "/approval"
                body = {"allow": allow, "arguments":pending["arguments"]}
                note = "Target is out of scope for this task"
                if not allow:
                    body["reason"] = note
                kwargs = {"token":"approve-token", "key":f"approve-{index}"}
                for invalid in ([note] if allow else [123, "a" * 241, "line\nbreak"]):
                    with self.assertRaises(HTTPError) as rejected:
                        app.api("POST", path, {**body, "reason":invalid}, **kwargs)
                    self.assertEqual(rejected.exception.code, 400)
                    rejected.exception.close()
                with self.assertRaises(HTTPError) as changed:
                    app.api("POST", path, {**body, "arguments":{"n":99}}, **kwargs)
                self.assertEqual(changed.exception.code, 409)
                changed.exception.close()
                with self.assertRaises(HTTPError) as forbidden:
                    app.api("POST", path, body, key="no-right")
                self.assertEqual(forbidden.exception.code, 403)
                forbidden.exception.close()
                self.assertEqual(len(peer.calls), index)
                decided = app.api("POST", path, body, **kwargs)
                self.assertEqual(app.wait(rid)["status"], "completed")
                if not allow:
                    self.assertEqual(decided["approval_decision"]["reason"], note)
                    self.assertEqual(decided["error"], "approval denied")
                    self.assertEqual(json.loads(peer.models[-1]["messages"][-1]["content"]),
                        {"error":"approval denied","reason":note,"retryable":False})
                    replay = app.api("POST", path, body, **kwargs)
                    self.assertEqual(replay["approval_decision"], decided["approval_decision"])
                    with self.assertRaises(HTTPError) as conflict:
                        app.api("POST", path, {**body, "reason":"something else"}, **kwargs)
                    self.assertEqual(conflict.exception.code, 409)
                    conflict.exception.close()
            self.assertEqual(len(peer.calls), 1)
            self.assertEqual(peer.calls[0][1]["arguments"], {"n":0})
            rid = invoke("docs_lookup", {})
            self.assertEqual(app.wait(rid, ("waiting",))["status"], "waiting")
            pending, = app.api("GET", "runs/" + rid + "/tool-calls")
            app.api("POST", f"tool-calls/{pending['id']}/approval", {
                "allow":False,"arguments":pending["arguments"],
            }, token="approve-token", key="legacy-denial")
            self.assertEqual(app.wait(rid)["status"], "completed")
            self.assertEqual(json.loads(peer.models[-1]["messages"][-1]["content"]),
                             {"error":"approval denied"})
            rid = invoke("docs_publish", {})
            self.assertEqual(app.wait(rid)["status"], "completed")
            denied, = app.api("GET", "runs/" + rid + "/tool-calls")
            self.assertEqual(denied["status"], "failed")
            self.assertEqual(len(peer.calls), 1)

    def test_one_agent_two_workspaces_and_an_ordinary_instance(self):
        peer, base, env = self.start_peer()
        actions = FILES + SHELL + SKILLS
        peer.instances = {ref: actions for ref in ("project-one", "project-two")}
        peer.instances["docs"] = ["lookup", "publish", "archive"]
        with Instance(env) as app:
            key, admin = self.connection(app)
            choices = self.choices(admin, "both")
            admin("PATCH", "agents/both", {"allowed_selection":list(choices.values())})
            options = app.api("GET", "agents/both/workspaces")
            self.assertEqual({o["workspace_ref"] for o in options}, {"one", "two"})
            sessions = [app.api("POST", "sessions", {"agent_id": "both",
                         "selection": [choices["project-"+project],choices["docs"]]})["id"]
                        for project in ("one", "two")]

            def invoke(session, name, arguments):
                rid = app.send(session, "use " + json.dumps([name, arguments]))["run_id"]
                completed = app.wait(rid)
                self.assertEqual(completed["status"], "completed", completed.get("error"))
                return app.api("GET", "runs/" + rid + "/tool-calls")

            def assert_project(calls, expected):
                call = calls[-1]
                self.assertEqual(call["status"], "completed", call.get("error"))
                self.assertEqual(call["result"]["structuredContent"]["project"], expected)
                self.assertEqual(call["binding"]["instance_ref"], expected)
                self.assertEqual(call["oi_call_id"], "oi-" + expected)

            assert_project(invoke(sessions[0], "exec_command", {"cmd": "pwd"}), "project-one")
            direct = {tool["function"]["name"] for tool in peer.models[0]["tools"]}
            self.assertTrue(set(actions) <= direct)
            self.assertEqual("docs_lookup" in direct, "code_exec" not in direct)

            def workspace_hint(request):
                return next(m["content"] for m in request["messages"]
                            if m["role"] == "system" and "Environment" in m["content"])

            self.assertIn("mac/one", workspace_hint(peer.models[0]))
            second_start = len(peer.models)
            assert_project(invoke(sessions[1], "read_file", {"path":"result.txt"}), "project-two")
            def schemas(req):
                return {t["function"]["name"]: t["function"]["parameters"] for t in req["tools"]}
            first, second = schemas(peer.models[0]), schemas(peer.models[second_start])
            self.assertEqual(set(first), set(second))
            self.assertEqual(first["read_file"]["properties"]["target"]["enum"], ["mac/one"])
            self.assertEqual(second["read_file"]["properties"]["target"]["enum"], ["mac/two"])
            self.assertIn("mac/two", workspace_hint(peer.models[second_start]))
            assert_project(invoke(sessions[0], "list_skills", {}), "project-one")

            direct_call, = invoke(sessions[1], "docs_lookup", {})
            if "code_exec" in direct:
                self.assertEqual(direct_call["status"], "failed")
            else:
                self.assertEqual(direct_call["status"], "completed")
                self.assertEqual(peer.calls[-1][1]["instance_ref"], "docs")
            before = len(peer.calls)
            found, = invoke(sessions[1], "search_tools", {"query":"docs_lookup"})
            self.assertEqual(found["result"]["items"][0]["name"], "docs_lookup")
            self.assertNotIn(key + ".docs.lookup", str(found["result"]))
            batch, = invoke(sessions[1], "search_tools", {"query": "docs lookup publish archive"})
            self.assertTrue(batch["result"]["related"])
            self.assertEqual({i["name"] for i in batch["result"]["items"]},
                             {"docs_lookup", "docs_publish", "docs_archive"})
            self.assertTrue(all(i["direct"] == ("code_exec" not in direct)
                                for i in batch["result"]["items"]))
            self.assertEqual(len(peer.calls), before)
            entered, release = threading.Event(), threading.Event()
            peer.model_gate = (entered, release)
            with ThreadPoolExecutor(max_workers=1) as pool:
                active = pool.submit(invoke, sessions[0], "read_file", {"path": "result.txt"})
                try:
                    self.assertTrue(entered.wait(8), "first workspace model call was not reached")
                    path = "sessions/" + sessions[0]
                    app.api("PATCH", path, {"expected_revision":app.api("GET",path)["revision"],
                            "selection":[choices["project-two"]]})
                finally:
                    release.set()
                denied, = active.result(timeout=30)
                self.assertEqual(denied["status"], "failed")
                self.assertEqual(len(peer.calls), before)
            assert_project(invoke(sessions[0], "read_file", {"path": "result.txt"}), "project-two")

    def test_instance_grants_sync_calls_and_native_images(self):
        peer, base, env = self.start_peer()
        with Instance(env) as app:
            key, admin = self.connection(app)
            def refresh():
                return admin("POST", f"plugins/{key}/refresh", {})

            choices = self.choices(admin, "whole")
            set_id = key + ".workbench"
            binding = [choices["workbench"]]
            admin("PATCH","agents/whole",{"allowed_selection":binding,"default_selection":binding})
            single = [dict(binding[0], actions=["view_image"])]
            admin("POST","agents",{"id":"single","allowed_selection":single,"default_selection":single})

            with self.assertRaises(HTTPError) as denied:
                admin("POST","agents",{"id":"none","allowed_selection":[],"default_selection":binding})
            denied.exception.close()
            unbound = admin("POST","agents",{"id":"none","allowed_selection":[]})
            with self.assertRaises(HTTPError) as denied:
                app.api("PATCH","agents/none",{"default_selection":binding})
            denied.exception.close()
            self.assertEqual(app.api("GET","agents/none"),unbound)

            def names(agent):
                return sorted(
                    t["model_name"]
                    for t in app.api("GET", "agents/" + agent + "/tools") if t["source"] == "oi"
                )
            self.assertEqual(names("none"), [])
            peer.instances["workbench"].append("list_directory")
            refresh()
            self.assertEqual(names("none"), [])
            self.assertEqual(names("single"), ["view_image"])
            self.assertEqual(names("whole"), ["list_directory", "view_image"])
            sid = app.api("POST", "sessions", {"agent_id": "whole"})["id"]
            rid = app.send(sid, "Read the image")["run_id"]
            run = app.wait(rid)
            self.assertEqual(
                run["status"], "completed", run.get("error") or run.get("stop_reason")
            )
            call, = app.api("GET", "runs/" + rid + "/tool-calls")
            self.assertEqual(call["tool_id"], set_id + ".view_image")
            self.assertEqual(call["oi_call_id"], "http-42")
            self.assertEqual(call["binding"]["source"], source("view_image"))
            self.assertEqual(peer.calls[0][1]["expected_source"], source("view_image"))
            self.assertEqual(call["result"]["content"][0]["data"], peer.image)
            first, second = peer.models
            self.assertIn("view_image", {t["function"]["name"] for t in first["tools"]})
            self.assertEqual(second["messages"][-2]["tool_call_id"], "tc-view_image")
            self.assertNotIn(peer.image[:80], second["messages"][-2]["content"])
            self.assertEqual(second["messages"][-1]["content"][-1]["image_url"]["url"],
                             "data:image/png;base64," + peer.image)

            peer.tool_error = {"call_id":"oi-43", "error":{"code":"FILE_NOT_FOUND","message":"image file missing"}}
            sid = app.api("POST", "sessions", {"agent_id": "whole"})["id"]
            failed_run = app.send(sid, "Read the missing image")["run_id"]
            app.wait(failed_run)
            failed = next(c for c in app.api("GET", "runs/" + failed_run + "/tool-calls")
                          if c["tool_id"] == set_id + ".view_image")
            self.assertEqual(
                (failed["status"], failed["oi_call_id"]), ("failed", "oi-43")
            )
            self.assertEqual(failed["result"]["structuredContent"]["error"], peer.tool_error["error"])
            peer.instances["other"].append("view_image")
            refresh()
            both = list(choices.values())
            admin("PATCH", "agents/whole", {"allowed_selection":both,"default_selection":both})
            self.assertEqual(names("whole").count("view_image"), 2)
            routes = {t["target"] for t in app.api("GET", "agents/whole/tools")
                      if t.get("model_name") == "view_image"}
            self.assertEqual(routes, {"mac/workbench", "mac/other"})
            admin("PATCH","agents/whole",{"allowed_selection":binding,"default_selection":binding})
            peer.offline = "workbench"
            status = refresh()
            cached = next(s for s in status["instances"] if s["id"] == set_id)
            self.assertFalse(cached["ready"])
            self.assertEqual(len(cached["members"]), 2)
            self.assertEqual(names("whole"), [])
            peer.offline, peer.fail_directory = None, True
            self.assertFalse(refresh()["healthy"])
            peer.fail_directory = False
            peer.hold_directory = True
            with ThreadPoolExecutor(max_workers=1) as executor:
                stale = executor.submit(refresh)
                try:
                    self.assertTrue(peer.snapshot_captured.wait(3))
                    del peer.instances["workbench"]
                    self.assertEqual(
                        [s["id"] for s in refresh()["instances"]], [key + ".other"]
                    )
                finally:
                    peer.release_snapshot.set()
                with self.assertRaises(HTTPError) as superseded:
                    stale.result(timeout=5)
                self.assertEqual(superseded.exception.code, 409)
                superseded.exception.close()
            self.assertEqual(
                [s["id"] for s in admin("GET", f"plugins/{key}/discovery")["instances"]],
                [key + ".other"],
            )
            self.assertEqual(names("whole"), [])
