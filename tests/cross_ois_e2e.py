"""Two Core OIS peers and a separately paired HTTP OIS. Only the model is synthetic."""

import argparse
import json
import os
import secrets
import shutil
import subprocess
import sys
import tempfile
import threading
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from harness import Instance, free_port
from oi_onboarding_e2e import request
from oi_workspace_e2e import eventually, launch, write

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from deploy import local_ref


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        last = body["messages"][-1]
        msg = {"role": "assistant"}
        mixed = getattr(self.server, "mixed", None)
        if mixed is not None or getattr(self.server, "program", False):
            if mixed is not None:
                self.server.offers.append({t["function"]["name"]: t["function"] for t in body["tools"]})
                operation = mixed.pop(0) if mixed else None
            elif last["role"] == "user":
                operation = ("search_tools", {"query": "read_pair"})
            elif (
                "code_mode_read_pair" in last["content"]
                and "from-agent" not in last["content"]
            ):
                operation = (
                    "code_exec",
                    {
                        "code": "return tools.call('code_mode_read_pair',{msg='from-agent'})"
                    },
                )
            else:
                operation = None
            if operation:
                msg["tool_calls"] = [
                    {
                        "id": secrets.token_hex(5),
                        "type": "function",
                        "function": {
                            "name": operation[0],
                            "arguments": json.dumps(operation[1]),
                        },
                    }
                ]
                finish = "tool_calls"
            else:
                msg["content"] = "done"
                finish = "stop"
        elif last["role"] == "user":
            code = """local info=tools.describe('filesystem_read_file')
            if input.expected then
                assert(type(info)=="table" and info.input_schema)
                assert(#tools.search('filesystem_read_file')==1)
                assert(not info.binding and not info.credential and not info.instance)
                local schema=info.input_schema
                local choices=schema.properties.target.enum
                assert(choices[1]=='executor/filesystem')
                assert(#choices==2 and choices[2]=='files/filesystem')
                local required=false
                for _, key in ipairs(schema.required) do
                    if key=='target' then required=true end
                end
                assert(required)
            else
                assert(info==nil and #tools.search('filesystem_read_file')==0)
            end
            return tools.parallel({{id='filesystem_read_file',args={target='executor/filesystem',path='sample.txt'}},
                                   {id='filesystem_read_file',args={target='files/filesystem',path='sample.txt'}}})"""
            msg["tool_calls"] = [
                {
                    "id": secrets.token_hex(5),
                    "type": "function",
                    "function": {
                        "name": "code_exec",
                        "arguments": json.dumps(
                            {"code": code, "input": {"expected": self.server.allow}}
                        ),
                    },
                }
            ]
            finish = "tool_calls"
        else:
            msg["content"] = "done"
            finish = "stop"
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(
            json.dumps(
                {"choices": [{"message": msg, "finish_reason": finish}]}
            ).encode()
        )


def check(args, root, stack):
    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    stack.callback(model.server_close)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    stack.callback(model.shutdown)
    test_env = {
        "TEST_DB": os.environ["LOOM_TEST_POSTGRES_URL"],
        "TEST_REDIS": os.environ["LOOM_TEST_REDIS_URL"],
    }
    bindings = {}
    marker = secrets.token_hex(20)
    home = root / "files"
    home.mkdir()
    (home / "sample.txt").write_text(marker)
    local = root / "nearby"
    local.mkdir()
    local_marker = secrets.token_hex(20)
    (local / "sample.txt").write_text(local_marker)
    suffix = ".exe" if os.name == "nt" else ""
    second_marker = secrets.token_hex(20)
    (local / "second.txt").write_text(second_marker)
    paired_dir = root / "http-files"
    paired_dir.mkdir()
    paired_marker = secrets.token_hex(20)
    (paired_dir / "sample.txt").write_text(paired_marker)
    # Keep a full catalog so search must promote a direct tool to the next request.
    paired_actions = ["read_file", "find_files", "search_content", "view_image"]
    dependency = {
        "instance_ref": local_ref("executor", "filesystem"),
        "action": "read_file",
        "expected_source": {
            "channel": "executor",
            "app": "filesystem",
            "action": "read_file",
        },
    }
    for name, app, action, manifest in [
        ("paired", "filesystem", "read_file", args.filesystem),
        ("files", "filesystem", "read_file", args.filesystem),
        ("executor", "code-mode", "execute", args.code_mode),
    ]:
        d = root / name
        url = f"http://127.0.0.1:{free_port()}"
        realm = name + "-" + secrets.token_hex(8)
        keys = {
            k: "TEST_" + name.upper() + "_" + k
            for k in ("KEY", "CONSUMER", "ADMIN", "DEVICE")
        }
        for k in keys.values():
            test_env[k] = secrets.token_hex(32)
        env = {**os.environ, **test_env}
        source = {"channel": name, "app": app, "action": action}
        channel = {"expected_host_id": name, "credential_env": keys["DEVICE"]}
        grants = [{"channel": name, "app": "filesystem", "actions": ["read_file"],
                   "access": {"credential_env": keys["CONSUMER"]}}]
        if name == "paired":
            grants[0]["actions"] = paired_actions
        if name == "executor":
            grants[0]["actions"].append("list_directory")
            channel["delegate_actions"] = ["code-mode.execute"]
            channel["app_consumers"] = {"code-mode": {
                "credential_env": keys["CONSUMER"], "instances": [dependency["instance_ref"]]
            }}
            # Only this test author has the complete live Code Mode surface.
            grants.append({"channel": name, "app": "code-mode", "all": True,
                           "access": {"credential_env": keys["CONSUMER"]}})
        server_config = {
            "version": 1,
            "server": {"listen": url.split("//")[1], "public_url": url},
            "admin": {"token_env": keys["ADMIN"]},
            "channels": {name: channel},
            "core": {
                "realm": realm,
                "endpoint": "ois",
                "database_env": "TEST_DB",
                "redis_url_env": "TEST_REDIS",
                "peers": {
                    "ra": {
                        "key_env": keys["KEY"],
                        "consumer_token_env": keys["CONSUMER"],
                    }
                },
            },
            "instance_grants": grants,
        }
        if name == "paired":
            # No Core peer or share grant for this identity. RA must use its own
            # scoped HTTP pairing, without exporting this instance to Lua.
            server_config.pop("core")
            server_config["server"]["data_file"] = "./server/config.json"
            paired_url, paired_admin = url, env[keys["ADMIN"]]
        write(d / "ois.yaml", server_config)
        launch(stack, args.bin / ("ois" + suffix), d / "ois.yaml", env, d)
        identity = eventually(lambda url=url: request(url + "/.well-known/loom-oi"))[
            "instance_id"
        ]
        cfg = d / "oic.yaml"
        write(
            cfg,
            {
                "version": 1,
                "host": {"id": name},
                "channel": {"id": name},
                "ois": {"url": url, "credential_env": keys["DEVICE"]},
                "app_config": {
                    "filesystem": {
                        "root": str({"files": home, "executor": local, "paired": paired_dir}[name]),
                        "read_only": True,
                    },
                    "code-mode": {
                        "state_dir": str(d / "programs"),
                        "approved_dependencies": {"read_pair": {"read": dependency}},
                    },
                },
            },
        )
        oic = args.bin / ("oic" + suffix)
        launch(stack, oic, cfg, env, d)
        ctl = [str(oic), "--config", str(cfg)]
        eventually(
            lambda ctl=ctl, env=env: (
                subprocess.run(
                    ctl + ["status"],
                    env=env,
                    capture_output=True,
                    timeout=5,
                    check=False,
                ).returncode
                == 0
            )
        )
        if name == "executor":
            # Only the authoring deployment publishes these management actions.
            pkg = d / "package"
            pkg.mkdir()
            manifest = manifest.resolve()
            shutil.copy2(manifest.parent / ("loom-code-mode" + suffix), pkg)
            (pkg / "app.yaml").write_text(
                manifest.read_text(encoding="utf8")
                + "\nexports: {actions: [execute,save_program,test_program,publish_program,unpublish_program]}\n",
                encoding="utf8",
            )
            for command in (["install", str(pkg / "app.yaml")], ["run", "code-mode"]):
                subprocess.run(
                    ctl + command,
                    env=env,
                    stdout=subprocess.PIPE,
                    check=True,
                    timeout=35,
                )
        for command in (["install", str(args.filesystem.resolve())], ["run", "filesystem"]):
            subprocess.run(ctl + command, env=env, stdout=subprocess.PIPE, check=True, timeout=35)
        if name == "paired":
            continue
        peer = {
            "realm": realm,
            "endpoint": "ois",
            "peer": "ra",
            "origin": url,
            "redis_url_env": "TEST_REDIS",
            "key_env": keys["KEY"],
            "consumer_token_env": keys["CONSUMER"],
        }
        bindings[identity] = peer
        if name == "files":
            files_id = identity
            peer["approval_instances"] = [local_ref("files", "filesystem")]
            test_env.update(
                LOOM_OI_LOCAL_URL=url,
                LOOM_OI_LOCAL_INSTANCE_ID=identity,
                LOOM_OI_LOCAL_OWNER="qa",
                LOOM_OI_LOCAL_WORKSPACE_TOKEN=env[keys["CONSUMER"]],
            )
        else:
            assert files_id != identity
            peer["executor"] = {
                "instance_ref": local_ref(name, app),
                "action": action,
                "expected_source": source,
                "local_instances": [dependency["instance_ref"]],
            }
            peer["share_with_executor"] = [files_id]
    test_env.update(
        LOOM_OI_PEERS=json.dumps(bindings),
        LOOM_NAMESPACE=realm + "-agent",
        LOOM_DATABASE_URL=test_env["TEST_DB"],
        LOOM_MODEL_ROUTES=json.dumps(
            {
                "test": {
                    "model": "fixture",
                    "base_url": f"http://127.0.0.1:{model.server_port}",
                }
            }
        ),
    )
    ra = stack.enter_context(Instance(test_env))

    def admin(method, path, data=None):
        return ra.api(method, path, data, token="admin-token")

    svc = eventually(
        lambda: next(
            (
                s
                for s in admin("GET", "catalog/toolsets")
                if s.get("instance_ref") == local_ref("files", "filesystem") and s.get("ready")
            ),
            None,
        )
    )
    admin("POST", "oi/connect", {"url": url})
    nearby = eventually(
        lambda: next(
            (
                s
                for s in admin("GET", "catalog/toolsets")
                if s.get("instance_ref") == dependency["instance_ref"] and s.get("ready")
            ),
            None,
        )
    )
    verify_published_program(
        ra, model, url, env[keys["CONSUMER"]], dependency, local_marker, second_marker
    )
    verify_mixed_routes(
        ra, admin, model, paired_url, paired_admin, paired_actions, paired_marker, local_marker
    )
    tool = svc["id"] + ".read_file"
    onbox = nearby["id"] + ".read_file"
    admin("POST", "agents", {"id": "reader"})
    candidates = admin("GET", "agents/reader/capabilities?all=true")
    selected = [{"ref": row["ref"], "actions": ["read_file"]} for row in candidates
                if row["instance_ref"] in {svc["instance_ref"], nearby["instance_ref"]}]
    assert len(selected) == 2
    admin("PATCH", "agents/reader", {"allowed_selection": selected})
    sid = ra.api("POST", "sessions", {"agent_id": "reader", "selection": selected})["id"]
    for approved in (True, False):
        if not approved:
            ra.stop()
            peer["share_with_executor"] = []
            ra.env["LOOM_OI_PEERS"] = json.dumps(bindings)
            ra.start()
        model.allow = approved
        rid = ra.send(sid, "read sample.txt")["run_id"]
        if approved:
            held = ra.wait(rid, ("waiting", "failed", "completed"), timeout=25)
            before = ra.api("GET", f"runs/{rid}/tool-calls")
            assert held["status"] == "waiting", [
                (c["tool_id"], c.get("error")) for c in before
            ]
            item = next(c for c in before if c["tool_id"] == tool)
            assert item["status"] == "awaiting_approval"
            for _ in range(2):
                ra.api(
                    "POST",
                    "tool-calls/" + item["id"] + "/approval",
                    {"allow": True, "arguments": item["arguments"]},
                    token="approve-token",
                    key="once",
                )
        run = ra.wait(rid, timeout=40)
        calls = ra.api("GET", f"runs/{rid}/tool-calls")
        details = [
            (c["tool_id"], c["status"], str(c.get("error"))[:295]) for c in calls
        ]
        assert run["status"] == "completed", (run.get("error"), details)
        parent = next(c for c in calls if c["tool_id"] == "code_exec")
        reads = [c for c in calls if c["tool_id"] == tool]
        assert parent["external_dispatch"]["transport"] == "core"
        native = [c for c in calls if c["tool_id"] == onbox]
        if not approved:
            # Routing one target via Lua and hiding the other would give the
            # model two different meanings for a single callable name.
            assert len(calls) == 1 and not native and not reads, details
            if parent["status"] == "failed":
                # Current executors validate the entire batch against their
                # delegated catalog before starting any child.
                error = parent["error"]
                assert error["code"] == "PROGRAM_ERROR" and "tools.parallel expects" in error["message"], details
                rejection = "batch"
            else:
                # Earlier executors report an individual error per denied item.
                assert parent["status"] == "completed", details
                assert len(parent["result"]) == 2 and all(r.get("error") for r in parent["result"]), details
                rejection = "per-item"
            assert marker not in str(parent) and local_marker not in str(parent)
            print("delegation denied", rejection, rid, details)
            continue
        assert len(native) == 1 and native[0]["external_dispatch"].get("delegated"), (
            details
        )
        assert (
            native[0]["parent_id"] == parent["id"]
            and native[0]["status"] == "completed"
            and native[0]["target"] == "executor/filesystem"
            and native[0]["arguments"] == {"path": "sample.txt"}
        ), details
        assert local_marker in str(parent["result"]), details
        assert len(reads) == 1 and reads[0]["parent_id"] == parent["id"], details
        assert reads[0]["external_dispatch"]["transport"] == "core"
        assert not reads[0]["external_dispatch"].get("delegated")
        assert reads[0]["target"] == "files/filesystem"
        assert reads[0]["arguments"] == {"path": "sample.txt"}
        assert marker in str(parent.get("result")), details
        print("delegation allowed", rid, details)


def verify_mixed_routes(ra, admin, model, origin, token, actions, paired_marker, local_marker):
    paired = local_ref("paired", "filesystem")
    nearby = local_ref("executor", "filesystem")
    pairing = admin("POST", "oi/connect", {"url": origin, "authorize": True})
    assert pairing["status"] == "authorization_required"
    verify = pairing["verification_url"]
    assert verify.startswith(origin + "/pair/")
    eventually(lambda: request(verify + "/instances", token=token)["instances"] == [paired])
    request(verify + "/approve", {"user_code": pairing["user_code"], "instances": [paired]}, token)
    completed = admin("POST", "oi/pairings/" + pairing["pairing_id"] + "/complete", {})
    assert completed["status"] == "connected"
    admin("POST", "agents", {"id": "mixed-reader"})
    other = local_ref("files", "filesystem")
    refs = {paired: actions, nearby: ["list_directory", "read_file"], other: ["read_file"]}

    def selection():
        rows = admin("GET", "agents/mixed-reader/capabilities?all=true")
        chosen = {r["instance_ref"]: {"ref": r["ref"], "actions": refs[r["instance_ref"]]}
                  for r in rows if r.get("ready") and r["instance_ref"] in refs}
        return chosen if len(chosen) == len(refs) else None

    choices = eventually(selection)
    allowed = list(choices.values())
    admin("PATCH", "agents/mixed-reader", {"allowed_selection": allowed, "default_selection": allowed})
    # This Agent can also reach another OIS by default. The explicit Session
    # must not suggest its instance as selectable or requestable.
    selected = [choices[paired], choices[nearby]]
    sid = ra.api("POST", "sessions", {"agent_id": "mixed-reader", "selection": selected})["id"]
    key = "filesystem_read_file"
    targets = ["executor/filesystem", "paired/filesystem"]
    code = """assert(tools.describe('filesystem_read_file')==nil)
              assert(#tools.search('filesystem_read_file')==0)
              assert(tools.describe('filesystem_list_directory').input_schema)
              return tools.call('filesystem_list_directory',{path='.'})"""
    model.offers = []
    model.mixed = [
        ("remote_agent_inspect", {"resource":"capability", "view":"discover", "query": "not-in-this-session"}),
        ("search_tools", {"query": key}),
        (key, {"path": "sample.txt"}),
        # Filesystem rejects embedded NUL. Generate one in the actual Lua
        # executor so the Core receipt exercises PostgreSQL before both reads.
        ("code_exec", {"code": r'return {payload="left\000right", literal="\\u0000"}'}),
        *((key, {"target": target, "path": "sample.txt"}) for target in targets),
        ("code_exec", {"code": code}),
    ]
    try:
        rid = ra.send(sid, "read both files and list local files")["run_id"]
        run = ra.wait(rid, timeout=55)
    finally:
        model.mixed = None
    calls = ra.api("GET", f"runs/{rid}/tool-calls")
    details = [(c["tool_id"], c["status"], str(c.get("error"))[:135]) for c in calls]
    assert run["status"] == "completed", details
    assert key not in model.offers[1] and key in model.offers[2], details
    assert all("code_exec" in offer for offer in model.offers)
    for offer in model.offers:
        assert "remote_agent_inspect" in offer and "remote_agent_access" not in offer
        assert {"discover_capabilities", "select_capabilities", "request_access"}.isdisjoint(offer)
    missed = next(c for c in calls if c["tool_id"] == "remote_agent.inspect")["result"]
    assert missed["status"] == "no_matching_capability" and "installation" not in missed
    visible = missed["visible"]["items"]
    assert {r["ref"] for r in visible} == {r["ref"] for r in selected}, details
    assert all(a["status"] == "allow" and a["active"] for r in visible for a in r["actions"])
    assert "remote_agent_access" not in str(missed)
    params = model.offers[2][key]["parameters"]
    assert params["properties"]["target"]["enum"] == targets and "target" in params["required"]
    found = next(c for c in calls if c["tool_id"] == "search_tools")["result"]
    assert any(t["name"] == key and t["direct"] and t["available"] == "next_request"
               for t in found["items"]), details
    failure, = [c for c in calls if c["status"] == "failed"]
    assert "TARGET_REQUIRED" in str(failure.get("error")), details
    reads = [c for c in calls if c["tool_id"].endswith(".read_file")]
    assert len(reads) == 2, details
    for target, marker in zip(targets, [local_marker, paired_marker]):
        item, = [c for c in reads if c["target"] == target]
        assert item["status"] == "completed" and not item.get("parent_id"), details
        assert item["entry"] == "direct" and item["arguments"] == {"path": "sample.txt"}
        assert marker in str(item["result"]), details
    encoded, parent = [c for c in calls if c["tool_id"] == "code_exec"]
    assert encoded["status"] == "completed" and encoded["result"]["encoding"] == "json", details
    note_id = encoded["result"]["note_ref"].split(":")[-1]
    note = ra.api("GET", f"sessions/{sid}/notes/{note_id}")
    assert json.loads(note["body"]) == {"payload": "left\0right", "literal": r"\u0000"}
    child, = [c for c in calls if c.get("parent_id") == parent["id"]]
    assert child["tool_id"].endswith(".list_directory") and child["status"] == "completed", details
    assert parent["status"] == "completed" and "second.txt" in str(parent["result"]), details
    assert paired_marker not in str(parent["result"]) and local_marker not in str(parent["result"])
    print("mixed native and delegated routes", rid, details)


def verify_published_program(ra, model, url, token, dependency, first, second):
    def author(action, arguments):
        return request(
            url + "/api/v1/exec",
            {
                "instance_ref": local_ref("executor", "code-mode"),
                "action": action,
                "expected_source": {
                    "channel": "executor",
                    "app": "code-mode",
                    "action": action,
                },
                "arguments": arguments,
            },
            token,
        )["result"]

    def directory():
        return next(
            (
                s
                for s in ra.api("GET", "catalog/toolsets", token="admin-token")
                if s.get("instance_ref") == local_ref("executor", "code-mode") and s.get("ready")
            ),
            None,
        )

    programs = eventually(directory)
    draft = {
        "id": "read_pair",
        "description": "Read two local files",
        "code": """local pair=tools.parallel({{id='read',args={path='sample.txt'}},
          {id='read',args={path='second.txt'}}}); return {first=pair[1],second=pair[2],msg=input.msg}""",
        "schema": {
            "input": {"type": "object", "properties": {"msg": {"type": "string"}}},
            "output": {"type": "object"},
        },
        "dependencies": {"read": dependency},
    }
    revision = author("save_program", draft)["revision"]
    dry_run = author(
        "test_program",
        {
            "id": "read_pair",
            "revision": revision,
            "input": {"msg": "test"},
            "mocks": {"read": "fixture"},
        },
    )
    assert len(dry_run["children"]) == 2
    assert all(c["status"] == "mocked" for c in dry_run["children"])
    key = programs["id"] + ".read_pair"
    assert key not in programs["members"]
    registered = author("publish_program", {"id": "read_pair", "revision": revision})
    assert registered["registration"]["published"]

    def sync():
        ra.api(
            "POST",
            "plugins/" + programs["id"].rsplit(".", 1)[0] + "/refresh",
            {},
            token="admin-token",
        )
        return key in (directory() or {}).get("members", [])

    eventually(sync)
    ra.api("POST", "agents", {"id": "pair-reader"}, token="admin-token")
    candidates = ra.api("GET", "agents/pair-reader/capabilities?all=true", token="admin-token")
    chosen = next(row for row in candidates if row["instance_ref"] == programs["instance_ref"])
    selected = [{"ref": chosen["ref"], "actions": ["read_pair"]}]
    ra.api("PATCH", "agents/pair-reader", {"allowed_selection": selected}, token="admin-token")
    sid = ra.api("POST", "sessions", {"agent_id": "pair-reader", "selection": selected})["id"]
    model.program = True
    rid = ra.send(sid, "read published pair")["run_id"]
    run = ra.wait(rid, timeout=50)
    calls = ra.api("GET", f"runs/{rid}/tool-calls")
    details = [
        (
            c["tool_id"],
            c["status"],
            str(c.get("error"))[:180],
            str(c.get("result"))[:190],
        )
        for c in calls
    ]
    assert run["status"] == "completed", details
    search = next(c for c in calls if c["tool_id"] == "search_tools")
    assert "code_mode_read_pair" in str(search["result"]) and "save_program" not in str(
        search["result"]
    ), details
    execution = next((c for c in calls if c["tool_id"] == key), None)
    assert execution and execution["status"] == "completed", details
    assert execution["external_dispatch"]["transport"] == "core"
    assert execution["external_dispatch"]["binding"]["action_revision"] == revision
    output = execution["result"]["structuredContent"]
    assert (
        output["msg"] == "from-agent"
        and first in str(output["first"])
        and second in str(output["second"])
    )
    second_revision = author(
        "save_program",
        {
            **draft,
            "expected_revision": revision,
            "code": draft["code"].replace("msg=input.msg", "msg=input.msg,version=2"),
        },
    )["revision"]
    assert second_revision != revision
    assert author("publish_program", {"id": "read_pair", "revision": second_revision})[
        "registration"
    ]["published"]
    eventually(sync)
    rid2 = ra.send(sid, "read updated pair")["run_id"]
    assert ra.wait(rid2, timeout=50)["status"] == "completed"

    def execution_of(run_id):
        return next(
            c for c in ra.api("GET", f"runs/{run_id}/tool-calls") if c["tool_id"] == key
        )

    updated = execution_of(rid2)
    assert updated["external_dispatch"]["binding"]["action_revision"] == second_revision
    assert updated["result"]["structuredContent"]["version"] == 2
    assert (
        execution_of(rid)["external_dispatch"]["binding"]["action_revision"] == revision
    )
    print("Earlier Run retains the first revision, new Run uses revision 2", rid2)
    author("unpublish_program", {"id": "read_pair"})
    eventually(lambda: not sync())
    preview = ra.api(
        "POST",
        "agents/pair-reader/tools/preview",
        {"session_id": sid},
        token="admin-token",
    )
    assert "code_mode_read_pair" not in str(preview)
    model.program = False
    print(
        "RA discovered and invoked published read_pair, verified both files and withdrawal",
        rid,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("bin", "code-mode", "filesystem"):
        parser.add_argument("--" + option, type=Path, required=True)
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as s:
        check(parser.parse_args(), Path(tmp), s)
