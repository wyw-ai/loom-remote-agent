"""Exercise private work, external delivery and mode changes without a live account."""
import json
import time
import unittest
from urllib.error import HTTPError

from acceptance_context import Provider, answer, tool
from harness import Instance


def send(text, **fields):
    return tool("send_direct_message", {"to": "owner", "content": text, "end_turn": True, **fields})


class Work(unittest.TestCase):
    def setUp(self):
        self.model = Provider()
        self.addCleanup(self.model.stop)
        self.app = Instance({
            "LOOM_DEFAULT_MODEL": "fixture",
            "LOOM_MODEL_ROUTES": json.dumps({"fixture": {
                "model": "test", "base_url": f"http://127.0.0.1:{self.model.http.server_port}/v1"
            }}),
        })
        self.addCleanup(self.app.__exit__, None, None, None)
        self.api = self.app.api
        agent = self.api("POST", "agents", {"id": "desk"})
        self.assertEqual(agent["work_mode"], "matter")
        self.root = "agents/desk"
        self.work = self.root + "/work"

    def reject(self, status, *args, **kwargs):
        with self.assertRaises(HTTPError) as err:
            self.api(*args, **kwargs)
        self.assertEqual(err.exception.code, status)
        err.exception.close()

    def claim_next(self, title):
        turn = len(self.model.calls) + 1

        def reply(_):
            if len(self.model.calls) == turn:
                return tool("remote_agent_dispatch", {
                    "operation": "start_matter", "title": title,
                    "goal": "reserved details", "evidence_refs": [],
                })
            return answer("ok")

        self.model.respond = reply

    def wait(self, delivery):
        done = self.app.wait(delivery["run_id"], timeout=12)
        self.assertEqual(done["status"], "completed", done.get("error"))
        self.assertFalse(self.model.errors)
        return done

    def test_arrange_closes_one_run_and_finishes_same_goal_without_input(self):
        def reply(_):
            responses = [
                tool("remote_agent_dispatch", {
                    "operation": "start_matter", "title": "Application", "goal": "Build",
                    "completion_condition": "passes checks", "evidence_refs": [],
                }),
                tool("remote_agent_control", {"operation": "arrange", "next": "check the deliverable"}),
                send("done", end_turn=False),
                tool("goal_complete", {"evidence": "verified"}),
                answer("private completion"),
            ]
            return responses[len(self.model.calls)-1]

        self.model.respond = reply
        first = self.api("POST", self.work, {"content": "build"}, key="build")
        self.wait(first)
        for _ in range(120):
            feed = self.api("GET", self.work)
            if feed["matters"][0]["status"] == "completed":
                break
            time.sleep(.1)
        item, = feed["matters"]
        self.assertEqual(item["evidence"], "verified")
        self.assertEqual(item["matter_id"], first["matter_id"])
        self.assertEqual([i["content"] for i in feed["items"]], ["build", "done"])
        self.assertTrue(feed["items"][-1]["automatic"])
        self.assertFalse(feed["initiative"]["gaps"])
        self.assertNotEqual(feed["initiative"]["main_id"], item["matter_id"])
        self.assertEqual(len(self.model.calls), 5)
        usage = self.api("GET", self.root + "/usage?matter_id=" + item["matter_id"])
        self.assertEqual(usage["continuation"]["calls"]["total"], 3)
        self.assertEqual(usage["review"]["calls"]["total"], 0)
        self.assertEqual(usage["runs"][-1]["trigger_kind"], "continuation")
        url = self.root + "/initiative"
        change = dict(enabled=False, earliest_minutes=5, latest_minutes=90,
                      expected_revision=feed["initiative"]["revision"])
        self.assertIsNone(self.api("POST", url, change)["latest_at"])
        self.reject(409, "POST", url, change)
        self.assertFalse(self.api("GET", url)["enabled"])

    def test_review_can_discover_and_resume_after_an_unplanned_stop(self):
        self.claim_next("Proofread")
        initial = self.api("POST", self.work, {"content":"check it"}, key="proof")
        self.wait(initial)
        gap, = self.api("GET", self.root + "/initiative")["gaps"]
        reviews = []

        def reply(payload):
            if "Private main Matter" not in payload["messages"][0]["content"]:
                return send("proofread")
            reviews.append(payload)
            if len(reviews) == 1:
                return tool("search_tools", {"query":"read_note"})
            if len(reviews) == 2:
                return tool("remote_agent_inspect", {
                    "resource": "matter", "view": "get", "matter_id": gap["matter_id"]
                })
            if len(reviews) == 3:
                return tool("remote_agent_dispatch", {
                    "operation":"resume_matter", "matter_id":gap["matter_id"],
                    "expected_revision":gap["revision"], "instruction":"finish proofreading"
                })
            return answer("private follow-up")

        self.model.respond = reply
        for _ in range(160):
            feed = self.api("GET", self.work)
            if len(reviews) >= 4 and feed["items"][-1]["content"] == "proofread":
                break
            time.sleep(.1)
        self.assertFalse(self.model.errors)
        self.assertEqual(len(reviews), 4)
        visible = json.loads(reviews[2]["messages"][-1]["content"])
        self.assertTrue(visible["summary_only"])
        self.assertEqual(visible["matter_id"], gap["matter_id"])
        self.assertNotIn("session_id", visible)
        self.assertNotIn("messages", visible)
        names = lambda p: {t["function"]["name"] for t in p["tools"]}
        self.assertIn("search_tools", names(reviews[0]))
        self.assertIn("remote_agent_dispatch", names(reviews[0]))
        self.assertIn("remote_agent_control", names(reviews[0]))
        self.assertNotIn("remote_agent_preview", names(reviews[0]))
        self.assertIn("remote_agent_preview", names(reviews[1]))
        self.assertNotIn("Host input event_ids", reviews[0]["messages"][0]["content"])
        self.assertIn("needs_review", reviews[0]["messages"][-1]["content"])
        self.assertEqual(feed["items"][-1]["content"], "proofread")
        self.assertEqual(feed["items"][-1]["matter_id"], initial["matter_id"])
        self.assertNotIn("private follow-up", str(feed["items"]))
        self.assertFalse(feed["initiative"]["gaps"])

    def test_private_review_tracks_its_handoff_without_polling_a_child_run(self):
        self.claim_next("Plan")
        self.wait(self.api("POST", self.work, {"content":"plan"}, key="plan"))
        reviews = []
        receipt = {}

        def reply(payload):
            messages = payload["messages"]
            if "Private main Matter" not in messages[0]["content"]:
                return answer("private note")
            reviews.append(payload)
            if len(reviews) == 1:
                return tool("remote_agent_dispatch", {
                    "operation":"start_matter", "placement":"separate", "title":"Read",
                    "goal":"review notes", "evidence_refs":[],
                })
            if len(reviews) == 2:
                receipt.update(json.loads(messages[-1]["content"])["receipt"])
                return tool("search_tools", {"query":"remote_agent_track"})
            if len(reviews) == 3:
                return tool("remote_agent_track", {
                    "event_id":receipt["event_id"], "matter_id":receipt["matter_id"],
                })
            return answer("IDLE")

        self.model.respond = reply
        for _ in range(150):
            if len(reviews) >= 4 or self.model.errors:
                break
            time.sleep(.1)
        self.assertFalse(self.model.errors)
        self.assertEqual(len(reviews), 4)
        self.assertNotIn("run_id", receipt)
        self.assertNotIn("remote_agent_preview", str(reviews[1]["tools"]))
        tracked = json.loads(reviews[-1]["messages"][-1]["content"])
        self.assertEqual(tracked["state"], "accepted")
        self.assertEqual(tracked["event_id"], receipt["event_id"])
        self.assertNotIn("private note", str(self.api("GET",self.work)["items"]))

    def test_private_reception_history_revision_and_mode_change(self):
        self.model.respond = lambda _: send("fixture reply")
        greeting = self.api("POST", self.work, {"content": "hi"}, key="a")
        self.wait(greeting)
        self.assertFalse(self.api("GET", self.work)["matters"])
        self.claim_next("launch")
        task = {"content": "follow up the launch"}
        start = self.api("POST", self.work, task, key="b")
        self.wait(start)
        self.assertEqual(start, self.api("POST", self.work, task, key="b"))
        self.reject(409, "POST", self.work, {"content": "different"}, key="b")
        feed = self.api("GET", self.work)
        item, = feed["matters"]
        self.assertEqual(item["title"], "launch")
        self.assertEqual([r["content"] for r in feed["items"]], ["hi", "fixture reply", task["content"]])
        self.assertNotIn("matter_id", feed["items"][0])
        mid = item["matter_id"]
        root = self.root + "/matters/" + mid
        pause = dict(expected_revision=item["revision"], status="paused")
        inactive = self.api("POST", root + "/status", pause)
        self.reject(409, "POST", root + "/status", pause)
        self.reject(409, "POST", self.work, {"content": "wait", "matter_id": mid}, key="c")
        resumed = self.api("POST", root + "/status", dict(expected_revision=inactive["revision"], status="active"))
        moved = self.api("POST", root + "/handoff", dict(expected_revision=resumed["revision"]))
        self.assertNotEqual(moved["session_id"], start["session_id"])
        self.model.respond = lambda _: send("ok")
        next_turn = self.api("POST", self.work, {"content": "go", "reply_to_event_id": start["event_id"]}, key="d")
        self.assertEqual(next_turn["session_id"], moved["session_id"])
        self.wait(next_turn)
        items = self.api("GET", self.work + "?matter_id=" + mid)["items"]
        self.assertEqual([r["content"] for r in items], [task["content"], "go", "ok"])
        self.api("PATCH", self.root, {"work_mode": "session"})
        session_turn = self.api("POST", self.work, {"content": "independent"}, key="e")
        self.wait(session_turn)
        self.assertNotEqual(session_turn["session_id"], moved["session_id"])
        self.assertEqual(self.api("GET", self.work + "?summary=1")["matters"][0]["matter_id"], mid)
        self.api("PATCH", self.root, {"work_mode": "matter"})
        self.assertEqual(self.api("GET", self.work + "?matter_id=" + mid)["items"], items)

    def test_native_send_obeys_tool_state_and_private_results_stay_private(self):
        path = self.root + "/access"
        def rule():
            rows = self.api("GET", path, token="admin-token")["items"]
            return next(r for r in rows if r["ref"] == "builtin"
                        and r["actions"] == ["send_direct_message"])

        self.assertEqual(rule()["status"], "allow")
        for state in ("ban", "ask", "allow"):
            row = rule()
            body = {"revision": row["revision"]} if row.get("revision") else {}
            self.api("POST", f"{path}/{row['id']}/{state}", body, key=state, token="admin-token")
            self.assertEqual(rule()["status"], state)
            self.model.respond = lambda _: send("restored") if state == "allow" else answer("private")
            self.wait(self.api("POST", self.work, {"content": state}, key=state))
            names = {t["function"]["name"] for t in self.model.calls[-1]["tools"]}
            self.assertEqual("send_direct_message" in names, state == "allow")
        self.assertEqual([i["content"] for i in self.api("GET", self.work)["items"]],
                         ["ban", "ask", "allow", "restored"])

    def test_only_explicit_sends_appear_and_read_is_not_a_delivery(self):
        replies = iter([send("one", end_turn=False), send("two", end_turn=False),
                        answer("internal result")])
        self.model.respond = lambda _: next(replies)
        start = self.api("POST", self.work, {"content": "news?"}, key="first")
        self.wait(start)
        items = self.api("GET", self.work)["items"]
        self.assertEqual([x["content"] for x in items], ["news?", "one", "two"])
        self.assertEqual(len({x["message_id"] for x in items}), 3)
        self.assertEqual(self.api("GET", "direct-inbox")["items"][0]["unread"], 2)
        self.assertFalse(self.api("GET", "direct-inbox", token="other-token")["items"])
        self.assertFalse(self.api("GET", "direct-inbox", token="inspector-token")["items"])
        self.reject(403, "GET", self.work, token="inspector-token")
        self.reject(403, "POST", self.work, {"content":"other"}, token="inspector-token", key="other")
        self.reject(403, "POST", self.work + "/read", {"message_id": items[-1]["message_id"]}, token="inspector-token")
        self.reject(403, "GET", "direct-inbox", token="source-token")
        for row in reversed(items):
            self.api("POST", self.work + "/read", {"message_id": row["message_id"]})
        self.assertEqual(self.api("GET", "direct-inbox")["items"][0]["unread"], 0)
        older = self.api("GET", self.work + "?before=" + items[-1]["message_id"])
        self.assertEqual([x["content"] for x in older["items"]], ["news?", "one"])
        self.assertEqual(len(self.model.calls), 3)
        self.model.respond = lambda _: send("see above", reply_to=items[1]["message_id"])
        self.wait(self.api("POST", self.work, {"content": "which?", "reply_to":items[1]["message_id"]}, key="second"))
        latest = self.api("GET", self.work)["items"]
        self.assertEqual([r["quote"]["content"] for r in latest[-2:]], ["one","one"])
        self.assertEqual(len(self.model.calls), 4)

    def test_external_quote_is_bounded_by_source_account_and_conversation(self):
        def route(e, original=None):
            body = {"action": "route", "target": {"agent_id": "desk"}}
            if original:
                body["reply_to_event_id"] = original
            return self.api("POST", f"events/{e}/deliveries", body, token="admin-token")

        def event(source="game", account="blue", room="one"):
            return self.api("POST", "events", {
                "source": source, "source_event_id": f"{source}-{account}-{room}-{len(self.model.calls)}",
                "type": "room.message", "metadata": {"account_id": account, "conversation_id": room},
                "content": "room message, not for the work feed",
            }, token="admin-token")["id"]

        self.claim_next("room-only-project")
        first = event()
        d = route(first)
        self.wait(d)
        self.assertEqual(route(first)["run_id"], d["run_id"])
        self.assertFalse(self.api("GET", self.work)["items"])
        self.assertNotIn("reserved details", json.dumps(self.api("GET", self.work)))
        for other in [event(room="two"), event(account="red"), event(source="mail")]:
            incoming = route(other, first)
            self.wait(incoming)
            self.assertNotEqual(incoming["session_id"], d["session_id"])
            self.assertNotIn("room-only-project", json.dumps(self.model.calls[-1]["messages"]))
        self.reject(404, "POST", self.work, {"content": "private", "matter_id": d["matter_id"]}, key="private")
        reply = route(event(), first)
        self.assertEqual(reply["session_id"], d["session_id"])
        self.wait(reply)
        self.assertFalse(self.api("GET", self.work)["items"])

    def test_usage_by_run_matter_and_agent_after_handoff(self):
        usage = self.root + "/usage"
        start_ms = int(time.time() - 2) * 1000
        greeting = self.api("POST", self.work, {"content": "hi"}, key="casual")
        self.wait(greeting)
        responses = iter([
            dict(tool("remote_agent_dispatch", {
                "operation": "start_matter", "title": "Watch", "goal": "private-goal",
                "evidence_refs": [], "placement": "current",
            }), usage={"prompt_tokens": 20, "completion_tokens": 5, "prompt_cache_hit_tokens": 0}),
            dict(answer("all set"), usage={"prompt_tokens": 80, "completion_tokens": 10,
                                          "prompt_tokens_details": {"cached_tokens": 50}}),
            dict(answer("still watching"), usage={"prompt_tokens": 100, "completion_tokens": 10}),
        ])
        self.model.respond = lambda _: next(responses)
        claimed = self.api("POST", self.work, {"content": "private-request"}, key="claim")
        self.wait(claimed)
        item, = self.api("GET", self.work)["matters"]
        mid = item["matter_id"]
        self.api("POST", self.root + "/matters/" + mid + "/handoff", {"expected_revision": item["revision"]})
        next_turn = self.api("POST", self.work, {"content": "progress", "matter_id": mid}, key="more")
        self.assertNotEqual(next_turn["session_id"], claimed["session_id"])
        self.wait(next_turn)
        self.api("PATCH", self.root, {"work_mode": "session"})
        matter = self.api("GET", usage + "?matter_id=" + mid)
        self.assertEqual(matter["tokens"], {"input": 200, "output": 25, "total": 225})
        self.assertEqual(matter["cache"], {"hit_tokens": 50, "miss_tokens": 50,
                                           "hit_rate": 0.5, "sampled_calls": 2})
        self.assertEqual(matter["calls"], {"reported": 3, "total": 3})
        self.assertEqual(matter["automatic"]["tokens"]["total"], 0)
        self.assertEqual(matter["watch_activity"], {"ignored": 0, "collected": 0, "woken": 0})
        self.assertNotIn("private-", json.dumps(matter))
        ids = [claimed["run_id"], next_turn["run_id"]]
        self.assertEqual([run["run_id"] for run in matter["runs"]], ids)
        detail = self.api("GET", "runs/" + ids[0] + "/usage")
        self.assertEqual(detail["trigger"], "user")
        self.assertEqual(detail["cache"]["hit_rate"], 0.5)
        self.assertEqual(len(detail["model_calls"]), 2)
        self.assertNotIn("private-", json.dumps(detail))
        batch = self.api("GET", usage + "?run_ids=" + ",".join(ids + ["unknown", ids[0]]))
        self.assertEqual(batch["runs"], matter["runs"])
        day = self.api("GET", usage + f"?from_ms={start_ms}&to_ms={int(time.time()+2)*1000}")
        self.assertEqual(day["calls"], {"reported": 3, "total": 4})
        self.assertEqual(day["matters"][0]["matter_id"], mid)
        self.assertEqual(day["matters"][0]["tokens"], matter["tokens"])
        self.assertIsNone(day["matters"][1]["matter_id"])
        self.assertIsNone(day["matters"][1]["tokens"]["total"])
        self.api("POST", "agents", {"id": "second"})
        self.assertFalse(self.api("GET", "agents/second/usage?run_ids=" + ids[0])["runs"])
        self.reject(404, "GET", "agents/second/usage?matter_id=" + mid)
        self.reject(403, "GET", usage + "?matter_id=" + mid, token="source-token")
        self.reject(404, "GET", usage + "?matter_id=" + mid, token="other-token")
        for invalid in ["", "?from_ms=123", "?from_ms=2&to_ms=2", "?run_ids=a&matter_id=b",
                        "?to_ms=1&from_ms=0&matter_id=" + mid, "?run_ids=" + ",".join(["x"]*151)]:
            self.reject(400, "GET", usage + invalid)


if __name__ == "__main__":
    unittest.main()
