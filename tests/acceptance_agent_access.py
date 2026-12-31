"""Tool permissions through existing event and delivery APIs on an isolated RA."""
import json
import unittest

from acceptance_context import Provider, answer, tool
from acceptance_prompt_events import scripted
from harness import Instance


def access(operation, request_id=None, member="remote_agent.track"):
    args = {"operation": operation}
    if request_id:
        args["request_id"] = request_id
    else:
        args.update(ref="admin", actions=[member])
    if operation == "acquire":
        args["reason"] = "Check the shared task"
    return tool("remote_agent_access", args)


class EventAccess(unittest.TestCase):
    def setUp(self):
        self.provider = Provider()
        self.addCleanup(self.provider.stop)
        route = {"model": "fixture",
                 "base_url": f"http://127.0.0.1:{self.provider.http.server_port}/v1"}
        self.app = Instance({
            "LOOM_WORKERS": "1",
            "LOOM_DEFAULT_MODEL": "fixture",
            "LOOM_MODEL_ROUTES": json.dumps({"fixture": route}),
        })
        self.addCleanup(self.app.__exit__, None, None, None)
        self.api = self.app.api
        self.api("POST", "agents", {"id": "helper"})
        self.sid = self.api("POST", "sessions", {"agent_id": "helper"})["id"]

    def state(self, member="remote_agent.track", ref="admin"):
        rows = self.api("GET", "agents/helper/access", token="admin-token")["items"]
        return next(r for r in rows if r["ref"] == ref and r["actions"] == [member])

    def turn(self, text, *steps, session=None, room="table", source="game", token="admin-token"):
        self.provider.respond = scripted(*steps, answer("done"))
        event = self.api("POST", "events", {
            "source": source, "content": text, "metadata": {"conversation_id": room}
        }, token=token)
        delivery = self.api("POST", f"events/{event['id']}/deliveries", {
            "target": {"session_id": session or self.sid}, "action": "start_run"
        })
        rid = delivery["run_id"]
        run = self.app.wait(rid, ("completed", "failed", "waiting"), timeout=30)
        self.assertEqual(run["status"], "completed", (run.get("error"), self.provider.errors))
        calls = self.api("GET", f"runs/{rid}/tool-calls")
        self.assertEqual(len(calls), len(steps))
        self.last_calls = calls
        return [c["status"] for c in calls]

    def test_plain_conversation_denial_approval_and_prohibition(self):
        self.assertEqual(self.turn("Check the task", access("acquire")), ["completed"])
        request = self.state()
        self.assertEqual(request["status"], "ask")
        self.assertTrue(request["pending"])
        self.turn("Skip it for now", access("deny", request["request_id"]))
        self.assertEqual(self.state()["status"], "ask")
        self.assertFalse(self.state()["pending"])
        self.turn("Try again", access("acquire"))
        second = self.state()["request_id"]
        self.assertNotEqual(request["request_id"], second)
        self.turn("Go ahead", access("allow", second))
        self.assertEqual(self.state()["status"], "allow")
        self.turn("Never check tasks again", access("ban"))
        self.assertEqual(self.state()["status"], "ban")
        self.turn("Lift the prohibition", access("unban"))
        self.assertEqual(self.state()["status"], "ask")

    def test_only_a_later_input_from_the_same_conversation_can_resolve(self):
        def reply_to_own_request(payload):
            reply = next(m for m in reversed(payload["messages"]) if m["role"] == "tool")
            return access("allow", json.loads(reply["content"])["request_id"])

        status = self.turn("Check the task", access("acquire"), reply_to_own_request)
        self.assertEqual(status, ["completed", "failed"])
        rid = self.state()["request_id"]
        other = self.api("POST", "sessions", {"agent_id": "helper"})["id"]
        for options in [{"room": "elsewhere"}, {"session": other}, {"source": "different"}]:
            with self.subTest(options=options):
                self.assertEqual(self.turn("Go ahead", access("allow", rid), **options), ["failed"])
                self.assertEqual(self.state()["request_id"], rid)
        status = self.turn("Go ahead", access("allow", rid),
                           access("ban", member="remote_agent.control"))
        self.assertEqual(status, ["completed", "failed"])
        self.assertEqual(self.state()["status"], "allow")
        self.assertEqual(self.state("remote_agent.control")["status"], "ask")

    def test_pinned_session_accepts_builtin_decisions_in_the_original_chat(self):
        # POST with explicit selection sets the private _selection_version marker.
        # The public revision includes that marker and must not change on approval.
        pinned = self.api("POST", "sessions", {"agent_id": "helper", "selection": []})
        chat = {"session": pinned["id"], "source": "wechat", "room": "group-1"}
        member = "harness.docs"
        self.assertEqual(self.state(member, "builtin")["status"], "ask")
        acquire = tool("remote_agent_access", {
            "operation": "acquire", "ref": "builtin", "actions": [member],
            "reason": "Check the plugin guide",
        })
        self.assertEqual(self.turn("Show the plugin guide", acquire, **chat), ["completed"])
        offered = {t["function"]["name"] for t in self.provider.calls[0]["tools"]}
        self.assertIn("remote_agent_access", offered)
        request = self.state(member, "builtin")
        self.assertTrue(request["pending"])
        rid = request["request_id"]
        for other in ({"room": "group-2"}, {"session": self.sid}):
            with self.subTest(other=other):
                self.assertEqual(self.turn("Go ahead", access("allow", rid), **(chat | other)),
                                 ["failed"])
                self.assertEqual(self.state(member, "builtin")["request_id"], rid)
        self.assertEqual(self.turn("That's fine", access("allow", rid), **chat), ["completed"])
        state = self.state(member, "builtin")
        self.assertEqual(state["status"], "allow")
        self.assertFalse(state["pending"])
        self.assertIn(member, {t["id"] for t in self.api("GET", "agents/helper/tools")})
        after = self.api("GET", "sessions/" + pinned["id"])
        self.assertEqual(after["selection"], [])
        self.assertEqual(after["revision"], pinned["revision"])

    def test_pinned_session_still_refuses_external_expansion(self):
        pinned = self.api("POST", "sessions", {"agent_id": "helper", "selection": []})
        attempt = tool("remote_agent_access", {
            "operation": "acquire", "ref": "office:docs", "actions": ["read"],
            "reason": "Read external documents",
        })
        self.assertEqual(self.turn("Read external documents", attempt, session=pinned["id"],
                                   source="wechat"), ["failed"])
        self.assertRegex(str(self.last_calls[0]["error"]), r"(?i)fixed|pinned|selection|defaults")
        after = self.api("GET", "sessions/" + pinned["id"])
        self.assertEqual(after["selection"], [])
        self.assertEqual(after["revision"], pinned["revision"])
        rows = self.api("GET", "agents/helper/access", token="admin-token")["items"]
        self.assertFalse(any(row["pending"] for row in rows))

    def test_existing_named_source_and_regular_admin_approval(self):
        # The publisher can use an existing named source. Delivery still goes
        # through the account that owns the session.
        options = {"source": "build-ci", "token": "ci-source"}
        self.turn("Check the task", access("acquire"), **options)
        self.turn("Proceed", access("allow", self.state()["request_id"]), **options)
        self.assertEqual(self.state()["status"], "allow")

        # An ordinary native request retains the management console review.
        self.provider.respond = scripted(access("acquire", member="remote_agent.control"),
                                         answer("done"))
        rid = self.app.send(self.sid, "Manage this run")["run_id"]
        run = self.app.wait(rid, ("completed", "failed", "waiting"), timeout=30)
        self.assertEqual(run["status"], "waiting")
        calls = self.api("GET", f"runs/{rid}/tool-calls")
        self.assertEqual([c["status"] for c in calls], ["awaiting_approval"])


if __name__ == "__main__":
    unittest.main()
