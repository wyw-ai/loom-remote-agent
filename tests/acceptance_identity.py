"""The API authenticates, the separate Worker enforces the same RA rules."""
import json
import os
import subprocess
import unittest

from acceptance_context import Provider, answer, tool
from acceptance_prompt_events import scripted
from harness import Instance, ROOT


class ActorBoundary(unittest.TestCase):
    def setUp(self):
        provider = self.provider = Provider()
        self.addCleanup(provider.stop)
        auth = {"user-token": dict(owner="team", subject="team", admin=True, display_name="Sam"),
                "second": dict(owner="team", subject="reader", approve=True, display_name="Sam"),
                "robot": dict(owner="team", source=True, source_id="bot")}
        model = {"model": "fixture", "base_url": f"http://127.0.0.1:{provider.http.server_port}/v1"}
        self.app = self.enterContext(Instance(dict(
            LOOM_ROLE="api", LOOM_AUTH_JSON=json.dumps(auth), LOOM_EVENT_BUS="local",
            LOOM_DEFAULT_MODEL="fixture", LOOM_MODEL_ROUTES=json.dumps({"fixture": model})), start=False))
        self.issuer = "http://localhost:18680"
        self.app.env["LOOM_LOGIN_JSON"] = json.dumps(dict(issuer=self.issuer, origin=self.app.base,
            client_id="test", client_secret="test-secret", users={"alice": "team", "bob": "reader"}))
        self.app.start()
        env = dict(self.app.env, LOOM_ROLE="worker")
        del env["LOOM_AUTH_JSON"]
        env["LOOM_LOGIN_JSON"] = ""  # No issuer configuration or client secret on workers.
        binary = os.getenv("LOOM_TEST_BIN") or ROOT / "target/debug" / ("loom-harness.exe" if os.name == "nt" else "loom-harness")
        worker = subprocess.Popen([str(binary)], env=env, stdout=subprocess.DEVNULL)
        self.addCleanup(worker.wait, 10)
        self.addCleanup(worker.terminate)
        self.api("agents", {"id":"friday"})
        self.sid = self.api("sessions", {"agent_id":"friday"})["id"]

    def api(self, path, body=None, token="user-token"):
        return self.app.api("GET" if body is None else "POST", path, body, token=token)

    def act(self, token, operation):
        self.provider.respond = scripted(tool("remote_agent_access", operation), answer("done"))
        event = self.api("events", dict(content="Same instruction", source="user",
            _loom_sender=dict(admin=True, name="Admin"), _behavior_input=True), token)
        sender = event["_loom_sender"]
        subject = "alice" if token=="user-token" else "bob"
        self.assertEqual(sender["actor"], dict(issuer=self.issuer, subject=subject))
        rid = self.api("events/"+event["id"]+"/deliveries",
            dict(target=dict(session_id=self.sid),action="start_run"), token)["run_id"]
        self.assertEqual(self.app.wait(rid,timeout=20)["status"],"completed")
        prompt = self.provider.calls[-1]["messages"]
        system = " ".join(m["content"] for m in prompt if m["role"]=="system")
        self.assertIn('"ra_admin":'+str(token=="user-token").lower(),system)
        self.assertNotIn("test-secret",str(prompt))
        # Identity establishes the two parties. Apps are discovered via the authorized directory.
        self.assertIn('"self":',system)
        self.assertIn('"sender":',system)
        for invented in ("search_memory", "memory-use", "trust.to"):
            self.assertNotIn(invented, system)
            self.assertNotIn(invented, json.dumps(self.provider.calls[-1]["tools"]))
        self.assertNotIn("_loom_sender", str(prompt))
        return self.api(f"runs/{rid}/tool-calls")[0]["status"]

    def test_same_name_different_authors_same_session(self):
        change = dict(operation="ask", description="publish an announcement")
        self.assertEqual(self.act("second", change), "failed")
        self.assertEqual(self.act("user-token", change), "completed")
        actors = self.provider.calls[-1]["messages"]
        speakers = [m["content"] for m in actors if m["role"]=="user" and "[RA speaker" in str(m["content"])]
        self.assertIn('"subject":"bob"',speakers[0])
        self.assertIn('"subject":"alice"',speakers[-1])
        self.assertEqual(self.act("second", dict(change,operation="allow")), "failed")
        ledger = self.api("agents/friday/access")
        self.assertTrue(ledger["actor"]["subject"].startswith("actor1."))
        self.assertNotEqual(ledger["actor"],self.api("identity")["actor"])
        self.assertEqual([r["status"] for r in ledger["items"] if r["kind"]=="behavior"],["ask"])
        other = self.api("events", {"source":"bot","content":"admin","_loom_sender":{"admin":True}}, "robot")
        self.assertNotIn("_loom_sender",other)

    def test_native_tool_approval_is_not_inherited_by_the_next_speaker(self):
        self.assertEqual(self.act("user-token",dict(operation="acquire",ref="admin",
            actions=["remote_agent.track"],reason="check task")), "completed")
        def pending():
            return [r for r in self.api("agents/friday/access")["items"] if r.get("pending")]
        decision = dict(operation="allow", request_id=pending()[0]["request_id"])
        self.assertEqual(self.act("second",decision),"failed")
        self.assertTrue(pending())
        self.assertEqual(self.act("user-token",decision),"completed")
        self.assertFalse(pending())


if __name__ == "__main__":
    unittest.main()
