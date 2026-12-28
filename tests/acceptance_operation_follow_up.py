"""A real RA and two isolated loopback fixtures. No credentials or remote hosts."""

import json
import threading
import unittest
from http.server import ThreadingHTTPServer
from urllib.error import HTTPError

from acceptance_context import Provider, answer, tool
from acceptance_oi_connect import Ois
from harness import Instance
from oi_workspace_e2e import eventually


class Operations(Ois):
    def do_GET(self):
        if self.path != "/api/v1/consumer/instances":
            return super().do_GET()
        actions = [{"name": name, "description": name, "inputSchema": {"type": "object"},
                    "source": {"channel": "test", "app": "sample", "action": name}}
                   for name in ("apply", "get_operation")]
        self.reply(200, {"instance_id": self.server.identity, "requires_pairing": False, "instances": [{
            "id": "peer", "host": "fixture", "channel": "test", "app": "sample",
            "ready": True, "actions": actions,
        }]})

    def do_POST(self):
        if self.path != "/api/v1/exec":
            return self.reply(404, {})
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.headers.get("Idempotency-Key"), req))
        result = {"operation_id": "example-379", "status": self.server.stage}
        if req["action"] == "apply":
            result.update(follow_up={"action": "get_operation", "operation_id": "example-379"},
                          install="PRIVATE-CONSOLE-COMMAND-" + "x" * 1600)
        self.reply(200, {"call_id": str(len(self.server.calls)), "result": result})


class OperationFollowUp(unittest.TestCase):
    def test_idle_restart_wakeup(self):
        peer = ThreadingHTTPServer(("127.0.0.1", 0), Operations)
        peer.identity, peer.product = "fixture-oi", "loom-oi"
        peer.calls, peer.requests, peer.stage = [], [], "waiting"
        t = threading.Thread(target=peer.serve_forever, daemon=True)
        t.start()
        self.addCleanup(t.join)
        self.addCleanup(peer.server_close)
        self.addCleanup(peer.shutdown)
        model = Provider()
        self.addCleanup(model.stop)

        def respond(payload):
            if len(model.calls) == 1:
                names = [t["function"]["name"] for t in payload["tools"]]
                action = next((n for n in names if n.endswith("_apply")), None)
                self.assertIsNotNone(action, names)
                return tool(action, {})
            return answer("waiting" if len(model.calls) == 2 else "finished")
        model.respond = respond
        routes = {"fixture": {"base_url": f"http://127.0.0.1:{model.http.server_port}/v1",
                              "model": "test"}}
        with Instance({"LOOM_MODEL_ROUTES": json.dumps(routes), "LOOM_DEFAULT_MODEL": "fixture",
                       "LOOM_NOTE_THRESHOLD": "1000"}) as ra:
            api = ra.api
            api("POST", "oi/connect", {"url": f"http://127.0.0.1:{peer.server_port}"}, token="admin-token")
            api("POST", "agents", {"id": "example"})
            rows = eventually(lambda: api("GET", "agents/example/capabilities?all=true", token="admin-token"))
            choice = [{"ref": next(r["ref"] for r in rows if r["app"] == "sample")}]
            api("PATCH", "agents/example", {"allowed_selection": choice}, token="admin-token")
            first, other = [api("POST", "sessions", {"agent_id": "example", "selection": choice})["id"]
                            for _ in range(2)]
            original = ra.send(first, "install and verify")["run_id"]
            run = ra.wait(original, timeout=10)
            self.assertFalse(model.errors, model.errors)
            self.assertEqual(run["status"], "completed")
            eventually(lambda: len(peer.calls) >= 2, timeout=10)
            self.assertEqual(api("GET", f"sessions/{first}/operation-state"),
                             {"pending": 1, "last_run_id": original, "unavailable": False})
            self.assertEqual(len(model.calls), 2)
            self.assertNotIn("PRIVATE-CONSOLE-COMMAND", json.dumps(api("GET", "events")))
            with self.assertRaises(HTTPError) as forged:
                api("POST", "events", {"type": "external.operation_finished", "status": "succeeded"})
            self.assertEqual(forged.exception.code, 400)
            forged.exception.close()

            def select(tools):
                session = api("GET", f"sessions/{first}")
                api("PATCH", f"sessions/{first}", {
                    "selection": tools, "expected_revision": session["revision"]})

            # A temporary revocation must suspend polls, including when the
            # original action remains in the Agent's allowed selection.
            count = len(peer.calls)
            select([])
            eventually(lambda: api("GET", f"sessions/{first}/operation-state")["unavailable"], timeout=12)
            self.assertEqual(len(peer.calls), count)
            self.assertEqual(len(model.calls), 2)
            select(choice)
            ra.stop()
            peer.stage = "succeeded"
            ra.start()
            resumed = eventually(lambda: (api("GET", f"sessions/{first}/runs")[1:] or [None])[0], timeout=22)
            self.assertEqual(ra.wait(resumed["id"], timeout=10)["status"], "completed")
            self.assertEqual(len(model.calls), 3)
            self.assertEqual(api("GET", f"sessions/{first}/operation-state"),
                             {"pending": 0, "last_run_id": resumed["id"], "unavailable": False})
            self.assertEqual(api("GET", f"sessions/{other}/runs"), [])
            events = [e for e in api("GET", "events") if e.get("type") == "external.operation_finished"]
            self.assertEqual(len(events), 1)
            self.assertEqual(events[0]["source_run_id"], original)
            self.assertEqual(events[0]["status"], "succeeded")
            self.assertEqual(events[0]["source"], "loom")
            history = api("GET", f"sessions/{first}/context/items")
            self.assertEqual(sum(item["role"] == "user" for item in history), 1)
            self.assertEqual(sum(item["role"] == "operation" for item in history), 1)
            self.assertIn("example-379", json.dumps(model.calls[2]["messages"][-1]))
            self.assertNotIn("PRIVATE-CONSOLE-COMMAND", json.dumps(events))
            self.assertEqual(len({key for key, _ in peer.calls}), len(peer.calls))
            for _, poll in peer.calls[1:]:
                self.assertEqual(poll["action"], "get_operation")
                self.assertEqual(poll["arguments"], {"operation_id": "example-379"})
            with self.assertRaises(HTTPError) as raised:
                api("POST", f"events/{events[0]['id']}/deliveries", {
                    "target": {"session_id": other}, "action": "start_run"})
            self.assertEqual(raised.exception.code, 409)
            raised.exception.close()


if __name__ == "__main__":
    unittest.main()
