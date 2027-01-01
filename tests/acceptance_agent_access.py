"""Tool permissions through existing event and delivery APIs on an isolated RA."""
import json
import unittest
from threading import Event
from urllib.error import HTTPError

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

    def test_behavior_context_refreshed_and_isolated(self):
        label = "eating green fruit"
        rule = tool("remote_agent_access", {"operation": "ban", "description": label})
        self.assertEqual(self.turn("Never eat green fruit", rule, source="user"), ["completed"])
        banned = self.state(label, "behavior")
        self.assertEqual((banned["kind"], banned["status"]), ("behavior", "ban"))

        def system():
            return " ".join(m["content"] for m in self.provider.calls[-1]["messages"]
                            if m["role"] == "system")
        self.assertIn(label, system())
        sid = self.api("POST", "sessions", {"agent_id": "helper", "selection": []})["id"]
        self.turn("What can you do?", session=sid)
        self.assertIn(label, system())
        self.api("POST", "agents", {"id": "other"})
        other = self.api("POST", "sessions", {"agent_id": "other"})["id"]
        self.turn("What can you do?", session=other)
        self.assertNotIn(label, system())
        self.assertEqual(self.turn("Go eat it", tool("remote_agent_access", {
            "operation": "acquire", "description": label}), session=sid), ["failed"])
        self.assertEqual(self.state(label, "behavior"), banned)
        self.assertEqual(self.state()["status"], "ask")

    def test_console_rules_replay_revision_and_removal(self):
        path = "agents/helper/access"
        endpoint = "/api/agents/{id}/access"
        docs = self.api("GET", "openapi.json", token="admin-token")["paths"]
        self.assertIn("post", docs[endpoint])
        self.assertIn("post", docs[endpoint + "/{rule}/remove"])
        self.assertNotIn(endpoint, self.api("GET", "openapi.json")["paths"])
        def post(url, body, key):
            return self.api("POST", url, body, token="admin-token", key=key)
        def rejects(url, body, key):
            with self.assertRaises(HTTPError) as context:
                post(url, body, key)
            self.assertIn(context.exception.code, (400, 409))
            context.exception.close()
        data = {"description": "booking travel", "status": "ban"}
        rejects(path, data | {"target": "here"}, "target")
        rejects(path, data | {"description": "first\nsecond"}, "newlines")
        row = post(path, data, "create")
        self.assertEqual(post(path, data, "create"), row)
        rejects(path, data, "duplicate")
        prefix = path + "/" + row["id"]
        old = {"revision": row["revision"]}
        next_row = post(prefix + "/ask", old, "ask")
        rejects(prefix + "/remove", old, "stale")
        rejects(prefix + "/allow", {"target": "secret"}, "no-target")
        rev = {"revision": next_row["revision"]}
        result = post(prefix + "/remove", rev, "del")
        self.assertEqual(result, post(prefix + "/remove", rev, "del"))
        self.assertEqual(result["status"], "removed")
        self.turn("Plan a trip")
        self.assertNotIn(data["description"], str(self.provider.calls[-1]["messages"]))

    def test_behavior_reply_resolves_only_in_original_conversation(self):
        label = "take supplies"
        def act(op):
            return tool("remote_agent_access", {"operation": op, "description": label})
        self.turn("Ask before taking supplies", act("ask"))
        self.turn("Take some", act("acquire"))
        pending = self.state(label, "behavior")
        self.assertTrue(pending["pending"])
        self.assertEqual(self.turn("Take some", act("acquire"), room="other"), ["completed"])
        receipt = self.last_calls[0]["result"]
        self.assertNotIn("request_id", receipt)
        self.assertNotIn("reason", receipt)
        allow = access("allow", pending["request_id"])
        self.assertEqual(self.turn("OK", allow, room="other"), ["failed"])
        self.assertEqual(self.turn("Not today", access("deny", pending["request_id"])), ["completed"])
        self.assertEqual(self.state(label, "behavior")["status"], "ask")
        self.assertFalse(self.state(label, "behavior")["pending"])
        self.assertEqual(self.turn("OK", allow), ["failed"])
        self.turn("Try again", act("acquire"), source="user")
        rid = self.state(label, "behavior")["request_id"]
        self.assertEqual(self.turn("OK", access("allow", rid), source="user"), ["completed"])
        self.assertEqual(self.state(label, "behavior")["status"], "allow")
        self.assertEqual(self.state()["status"], "ask")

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

    def test_existing_named_source(self):
        # The publisher can use an existing named source. Delivery still goes
        # through the account that owns the session.
        options = {"source": "build-ci", "token": "ci-source"}
        self.turn("Check the task", access("acquire"), **options)
        self.turn("Proceed", access("allow", self.state()["request_id"]), **options)
        self.assertEqual(self.state()["status"], "allow")

    def test_native_session_request_and_reply(self):
        self.provider.respond = scripted(access("acquire"), answer("May I track tasks?"))
        rid = self.app.send(self.sid, "Check the task")["run_id"]
        self.wait_completed(rid)
        request = self.state()
        self.assertTrue(request["pending"])
        allow = access("allow", request["request_id"])
        other = self.api("POST", "sessions", {"agent_id": "helper"})["id"]
        self.assertEqual(self.turn("Yes", allow, session=other, source="user"), ["failed"])
        self.assertTrue(self.state()["pending"])
        self.provider.respond = scripted(allow, answer("Granted"))
        rid = self.app.send(self.sid, "Go ahead")["run_id"]
        self.wait_completed(rid)
        self.assertEqual(self.state()["status"], "allow")
        self.assertFalse(self.state()["pending"])

    def test_background_request_still_requires_review(self):
        self.provider.respond = scripted(access("acquire"), answer("done"))
        event = self.api("POST", "events", {
            "source": "scheduler", "type": "timer.fired", "content": "Check the task",
        }, token="admin-token")
        rid = self.api("POST", f"events/{event['id']}/deliveries", {
            "target": {"session_id": self.sid}, "action": "start_run"
        })["run_id"]
        run = self.app.wait(rid, ("completed", "failed", "waiting"), timeout=30)
        self.assertEqual(run["status"], "waiting")
        calls = self.api("GET", f"runs/{rid}/tool-calls")
        self.assertEqual([c["status"] for c in calls], ["awaiting_approval"])

    def request_in_matter(self):
        self.assertEqual(self.api("GET", "agents/helper")["work_mode"], "matter")
        self.work = "agents/helper/work"
        question = "可以放行任务查询吗？以后也能用，直到你撤销。"
        self.provider.respond = scripted(
            tool("remote_agent_dispatch", {
                "operation": "start_matter", "placement": "current",
                "title": "查进度", "goal": "跟进任务", "evidence_refs": [],
            }),
            access("acquire"),
            tool("send_direct_message", {"to": "owner", "content": question, "end_turn": True}),
        )
        first = self.api("POST", self.work, {"content": "查一下任务进度"}, key="start")
        self.wait_completed(first["run_id"])
        self.assertFalse(self.api("GET", "access-requests?agent_id=helper", token="admin-token"))
        offered = {t["function"]["name"] for t in self.provider.calls[-1]["tools"]}
        self.assertIn("send_direct_message", offered)
        self.assertNotIn("ask_user", offered)
        request = self.state()
        self.assertEqual(request["status"], "ask")
        self.assertTrue(request["pending"])
        _, reply = self.api("GET", self.work)["items"]
        self.assertEqual((reply["role"], reply["content"]), ("assistant", question))
        self.assertEqual(reply["matter_id"], first["matter_id"])
        return reply, request["request_id"]

    def wait_completed(self, rid):
        run = self.app.wait(rid, ("completed", "failed", "waiting"), timeout=20)
        self.assertEqual(run["status"], "completed", (run.get("error"), self.provider.errors))
        self.assertFalse(self.provider.errors)
        return run

    def test_matter_quoted_refusal_keeps_tool_askable(self):
        question, request_id = self.request_in_matter()
        self.provider.respond = scripted(access("deny", request_id), answer("Understood"))
        reply = self.api("POST", self.work, {
            "content": "这次先不用", "reply_to": question["message_id"],
        }, key="decline")
        self.wait_completed(reply["run_id"])
        self.assertEqual(reply["matter_id"], question["matter_id"])
        decision = self.state()
        self.assertEqual(decision["status"], "ask")
        self.assertFalse(decision["pending"])

    def plain_reply_during_review(self, text, operation):
        question, request_id = self.request_in_matter()
        mid = question["matter_id"]
        pending = self.api("GET", self.work)
        original, = pending["matters"]
        self.assertEqual(original["status"], "waiting_user")
        self.assertFalse(original["needs_review"])
        self.assertFalse(pending["initiative"]["gaps"])

        # A different, unfinished commitment causes a real main Matter review.
        # Let its model try to resume the waiting task with a current revision.
        self.provider.respond = scripted(
            tool("remote_agent_dispatch", {
                "operation": "start_matter", "placement": "current",
                "title": "核对报告", "goal": "整理报告", "evidence_refs": [],
            }),
            answer("unfinished"),
        )
        other = self.api("POST", self.work, {"content": "另外整理报告"}, key="another")
        self.wait_completed(other["run_id"])
        gap, = self.api("GET", self.work)["initiative"]["gaps"]
        self.assertEqual(gap["matter_id"], other["matter_id"])
        reviewing, replied = Event(), Event()

        def forward(payload):
            messages = payload["messages"]
            system = " ".join(m["content"] for m in messages if m["role"] == "system")
            self.assertIn(mid, system)
            self.assertRegex(system, r'"awaiting_decision":\s*true')
            self.assertNotIn(request_id, str(messages))
            return tool("remote_agent_dispatch", {
                "operation": "forward_to_matter", "matter_id": mid, "instruction": "处理用户的答复",
            })

        def decide(payload):
            system = " ".join(m["content"] for m in payload["messages"] if m["role"] == "system")
            self.assertIn(request_id, system)
            return access(operation, request_id)

        response = "已获授权" if operation == "allow" else "本次不查"
        conversation = scripted(
            forward, answer("Forwarded"), decide,
            tool("send_direct_message", {"to": "owner", "content": response, "end_turn": True}),
        )

        def respond(payload):
            if "Private main Matter" not in payload["messages"][0]["content"]:
                return conversation(payload)
            if reviewing.is_set():
                return answer("leave it with the user")
            self.assertNotIn(request_id, str(payload["messages"]))
            reviewing.set()
            self.assertTrue(replied.wait(10))
            return tool("remote_agent_dispatch", {
                "operation": "resume_matter", "matter_id": mid,
                "expected_revision": original["revision"], "instruction": "继续查进度",
            })

        self.provider.respond = respond
        # The UI sends only a plain message. Neither an approval API nor a
        # Matter ID, request ID or quote accompanies the user's decision.
        try:
            self.assertTrue(reviewing.wait(15), self.provider.errors)
            reception = self.api("POST", self.work, {"content": text}, key="reply")
        finally:
            replied.set()
        source = self.wait_completed(reception["run_id"])
        self.assertNotEqual(reception["matter_id"], mid)
        self.assertEqual(source["transferred_to"], mid)
        dispatch, = self.api("GET", f"runs/{source['id']}/tool-calls")
        recipient = self.wait_completed(dispatch["result"]["run_id"])
        self.assertEqual(recipient["transferred_from_run_id"], source["id"])
        self.assertEqual(recipient["input"]["id"], source["input"]["id"])
        self.assertEqual(recipient["matter_id"], mid)
        reply = self.api("GET", self.work)["items"][-1]
        self.assertEqual((reply["role"], reply["content"], reply["matter_id"]),
                         ("assistant", response, mid))
        self.assertFalse(self.api("GET", "access-requests?agent_id=helper", token="admin-token"))
        runs = self.api("GET", "runs?agent_id=helper")
        self.assertCountEqual([r["input"]["type"] for r in runs if r.get("matter_id") == mid],
                              ["user.message", "matter.transfer"])
        review, = [r for r in runs if r["input"]["type"] == "matter.review"]
        resume, = self.api("GET", f"runs/{review['id']}/tool-calls")
        self.assertEqual(resume["arguments"]["operation"], "resume_matter")
        self.assertFalse((resume.get("result") or {}).get("scheduled"))
        decision = self.state()
        self.assertEqual(decision["status"], "allow" if operation == "allow" else "ask")
        self.assertFalse(decision["pending"])

    def test_matter_plain_reply_can_be_forwarded_to_the_requesting_matter(self):
        self.plain_reply_during_review("可以", "allow")

    def test_matter_plain_refusal_during_review_does_not_reopen_approval(self):
        self.plain_reply_during_review("这次不用了", "deny")


if __name__ == "__main__":
    unittest.main()
