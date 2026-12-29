"""Exercise the direct management contract through a real single-worker RA."""
import json
import unittest

from acceptance_context import Provider, answer, tool
from acceptance_prompt_events import apply_preview, scripted
from harness import Instance


def last_result(payload):
    reply = next(m for m in reversed(payload["messages"]) if m["role"] == "tool")
    return json.loads(reply["content"])


def preview(name, **spec):
    return tool("remote_agent_preview", {
        "resource": "agent", "operation": "create", "desired": {"name": name, **spec}
    })


class Management(unittest.TestCase):
    def setUp(self):
        provider = self.provider = Provider()
        self.addCleanup(provider.stop)
        self.app = Instance({
            "LOOM_WORKERS": "1",
            "LOOM_DEFAULT_MODEL": "fixture",
            "LOOM_MODEL_ROUTES": json.dumps({"fixture": {
                "model": "fixture",
                "base_url": f"http://127.0.0.1:{provider.http.server_port}/v1",
            }}),
        })
        self.addCleanup(self.app.__exit__, None, None, None)
        self.api = self.app.api
        self.admin = self.api("POST", "agents", {"id": "manager", "capability_mode": "full"},
                              token="admin-token")["id"]

    def turn(self, *steps, actor=None):
        sid = self.api("POST", "sessions", {"agent_id": actor or self.admin})["id"]
        self.provider.respond = scripted(*steps)
        rid = self.app.send(sid, "please help")["run_id"]
        run = self.app.wait(rid, timeout=20)
        self.assertEqual(run["status"], "completed", (run.get("error"), self.provider.errors))
        return self.api("GET", f"runs/{rid}/tool-calls")

    def test_single_worker_yields_and_returns_child_output(self):
        def dispatch(payload):
            return tool("remote_agent_dispatch", {"target": last_result(payload)["id"],
                                                   "content": "produce one diagram"})

        def track(payload):
            return tool("remote_agent_track", {"operation_id": last_result(payload)["operation_id"],
                                                "wait": True})

        calls = self.turn(preview("Designer", model="fixture"), apply_preview, dispatch, track,
                          answer("diagram.html"), answer("sent"))
        self.assertEqual([c["status"] for c in calls], ["completed"] * 4, calls)
        self.assertEqual(calls[-1]["result"]["status"], "completed")
        self.assertEqual(calls[-1]["result"]["result"], "diagram.html")
        self.assertEqual(len(self.api("GET", "runs")), 2)

    def test_same_plan_replay_and_cross_session_rejection(self):
        ref = {}

        def capture(payload):
            ref["plan_ref"] = last_result(payload)["plan_ref"]
            return tool("remote_agent_apply", ref)

        calls = self.turn(preview("Reviewer"), capture,
                          lambda _: tool("remote_agent_apply", ref), answer("ok"))
        self.assertEqual(calls[1]["result"], calls[2]["result"])
        self.assertEqual([a["name"] for a in self.api("GET", "agents")].count("Reviewer"), 1)
        denied = self.turn(tool("remote_agent_apply", ref), answer("denied"))
        self.assertEqual(denied[0]["status"], "failed")
        self.assertIn("another conversation", str(denied[0]["error"]))

    def test_standard_cannot_create_and_missing_app_yields_no_plan(self):
        ordinary = self.api("POST", "agents", {"id": "ordinary"})
        calls = self.turn(preview("Unwanted"), answer("denied"), actor=ordinary["id"])
        self.assertEqual(calls[0]["status"], "failed")
        missing = self.turn(preview("Not ready", capabilities=["nonexistent-app"]),
                            answer("need access"))[0]["result"]
        self.assertEqual(missing["status"], "needs_input")
        self.assertTrue(missing["missing"])
        self.assertNotIn("plan_ref", missing)
        self.assertFalse({"Unwanted", "Not ready"} & {a["name"] for a in self.api("GET", "agents")})


    def test_intervening_edit_preserved_and_full_change_needs_review(self):
        target = self.api("POST", "agents", {"id": "colleague", "name": "Colleague"})

        def change_while_pending(payload):
            self.api("PATCH", "agents/colleague", {"description": "human edit"})
            return apply_preview(payload)

        calls = self.turn(tool("remote_agent_preview", {
            "resource": "agent", "operation": "update", "target": target["name"],
            "desired": {"description": "planned"},
        }), change_while_pending, preview("Administrator", capability_mode="full"),
            answer("review required"))
        self.assertEqual(calls[1]["status"], "failed")
        self.assertIn("conflict", str(calls[1]["error"]))
        self.assertTrue(calls[2]["result"]["requires_approval"])
        self.assertEqual(self.api("GET", "agents/colleague")["description"], "human edit")

    def test_invalid_restore_cannot_produce_an_applicable_plan(self):
        calls = self.turn(tool("remote_agent_preview", {
            "resource": "agent", "operation": "restore", "target": "self",
            "revision": "no-such-revision",
        }), answer("cannot restore"))
        self.assertEqual(calls[0]["status"], "failed")
        self.assertNotIn("plan_ref", calls[0].get("result") or {})


if __name__ == "__main__":
    unittest.main()
