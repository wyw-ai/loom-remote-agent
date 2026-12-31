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

    def allow(self, actor, *members):
        path = f"agents/{actor}/access"
        rows = self.api("GET", path, token="admin-token")["items"]
        for member in members:
            row = next(r for r in rows if r["ref"] == "admin" and r["actions"] == [member])
            self.api("POST", f"{path}/{row['id']}/allow", {}, token="admin-token",
                     key="allow-" + row["id"])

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


    def test_allowed_management_tools_create_and_promote_without_reapproval(self):
        actor = self.api("POST", "agents", {"id": "ordinary"})["id"]
        self.allow(actor, "remote_agent.preview", "remote_agent.apply")

        # Both tool decisions survive a new session but do not promote the caller.
        calls = self.turn(preview("Standard helper"), apply_preview, answer("ok"), actor=actor)
        self.assertEqual([c["status"] for c in calls], ["completed", "completed"])
        self.assertEqual(calls[-1]["result"]["capability_mode"], "standard")
        promoted = self.turn(preview("Full helper", capability_mode="full"), apply_preview,
                             answer("done"), actor=actor)
        self.assertEqual([c["status"] for c in promoted], ["completed"] * 2, promoted)
        self.assertNotIn("requires_approval", promoted[0]["result"])
        created = promoted[1]["result"]
        self.assertEqual(self.api("GET", "agents/" + created["id"])["capability_mode"], "full")
        standard_id = calls[-1]["result"]["id"]
        changed = self.turn(tool("remote_agent_preview", {
            "resource": "agent", "operation": "update", "target": standard_id,
            "desired": {"capability_mode": "full"},
        }), apply_preview, answer("ok"), actor=actor)
        self.assertEqual([c["status"] for c in changed], ["completed"] * 2, changed)
        self.assertEqual(self.api("GET", "agents/" + standard_id)["capability_mode"], "full")
        self.assertEqual(self.api("GET", "agents/" + actor)["capability_mode"], "standard")

    def test_self_configuration_keeps_the_callers_real_mode_and_permissions(self):
        actor = self.api("POST", "agents", {"id": "ordinary"})["id"]
        self.allow(actor, "remote_agent.inspect")

        def runtime():
            return tool("remote_agent_inspect", {"resource": "runtime"})

        def can_rename(action):
            rows = self.api("GET", f"management-candidates?resource=agent&agent_id={actor}"
                            f"&field=name&operation=update&action={action}")
            return any(row["id"] == actor for row in rows)

        def change(desired):
            return tool("remote_agent_preview", {
                "resource": "agent", "operation": "update", "target": "self", "desired": desired,
            })

        before = self.turn(runtime(), change({"name": "not allowed"}), answer("ok"), actor=actor)
        self.assertEqual(before[0]["result"]["capability_mode"], "standard")
        self.assertFalse(before[0]["result"]["can_manage_agents"])
        self.assertEqual(before[1]["status"], "failed")
        self.allow(actor, "remote_agent.preview")
        self.assertTrue(can_rename("preview"))
        self.assertFalse(can_rename("apply"))
        partial = self.turn(change({"name": "preview only"}), apply_preview, answer("ok"), actor=actor)
        self.assertEqual([c["status"] for c in partial], ["completed", "failed"], partial)
        self.allow(actor, "remote_agent.apply")
        self.assertTrue(can_rename("apply"))
        calls = self.turn(runtime(), tool("remote_agent_inspect", {"resource": "agent", "target": "self"}),
                          change({"name": "Updated", "description": "Ready", "model": "fixture"}),
                          apply_preview, answer("ok"), actor=actor)
        self.assertEqual([c["status"] for c in calls], ["completed"] * 4, calls)
        self.assertTrue(calls[0]["result"]["can_manage_agents"])
        self.assertEqual(calls[0]["result"]["capability_mode"], "standard")
        self.assertIn("name", calls[1]["result"]["writable_fields"])
        for patch in ({"capability_mode": "full"}, {"grants": {"operations": ["plugins.install"]}},
                      {"allowed_selection": []}, {"instructions": {"owner": "replaced"}},
                      {"tools": [{"tool": "plugins.install"}]}):
            with self.subTest(patch=patch):
                denied = self.turn(change(patch), answer("denied"), actor=actor)
                self.assertEqual(denied[0]["status"], "failed", denied)
                self.assertNotIn("plan_ref", denied[0].get("result") or {})
        saved = self.api("GET", "agents/" + actor)
        self.assertEqual(saved["name"], "Updated")
        self.assertEqual(saved["capability_mode"], "standard")

    def test_catalog_plugin_install_and_update_follow_tool_grants(self):
        actor = self.api("POST", "agents", {"id": "ordinary"})["id"]
        self.allow(actor, "remote_agent.preview", "remote_agent.apply")
        for version in ("1", "2"):
            self.api("POST", "plugins/sample/versions", {
                "version": version, "code": "return function(loom) end",
                "manifest": {"agent_config_schema": {
                    "type": "object", "properties": {"label": {"type": "string"}},
                }},
            }, token="admin-token")
        self.api("POST", "plugins", {
            "id": "foreign", "package": "sample", "version": "1", "owner": "another",
        }, token="admin-token")

        def update(target, **desired):
            return tool("remote_agent_preview", {
                "resource": "runtime", "operation": "update_plugin",
                "target": target, "desired": desired,
            })

        install = tool("remote_agent_preview", {
            "resource": "runtime", "operation": "install_plugin",
            "desired": {"package": "sample", "version": "1"},
        })
        calls = self.turn(install, apply_preview, update("sample", enabled=True, version="2",
                          settings={"label": "tested"}), apply_preview, answer("ok"), actor=actor)
        self.assertEqual([c["status"] for c in calls], ["completed"] * 4, calls)
        self.assertFalse(calls[1]["result"]["instance"]["enabled"])
        saved = self.api("GET", "plugins/sample", token="admin-token")
        self.assertTrue(saved["enabled"])
        self.assertEqual(saved["version"], "2")
        self.assertEqual(self.api("GET", "settings/sample", token="admin-token")["label"], "tested")
        changed = self.turn(tool("remote_agent_preview", {
            "resource": "agent", "operation": "update", "target": "self",
            "desired": {"extensions": {"sample": {"label": "personal"}}},
        }), apply_preview, answer("ok"), actor=actor)
        self.assertEqual([c["status"] for c in changed], ["completed"] * 2, changed)
        self.assertEqual(self.api("GET", "agents/" + actor)["extensions"]["sample"]["label"],
                         "personal")
        denied = self.turn(update("foreign", enabled=True), update("webui", enabled=False),
                           update("sample", version="missing"), update("sample", owner="another"),
                           answer("denied"), actor=actor)
        self.assertEqual([c["status"] for c in denied], ["failed"] * 4, denied)
        self.assertEqual(self.api("GET", "plugins/sample", token="admin-token"), saved)

    def test_intervening_edit_preserved_and_full_change_applies_directly(self):
        target = self.api("POST", "agents", {"id": "colleague", "name": "Colleague"})

        def change_while_pending(payload):
            self.api("PATCH", "agents/colleague", {"description": "human edit"})
            return apply_preview(payload)

        calls = self.turn(tool("remote_agent_preview", {
            "resource": "agent", "operation": "update", "target": target["name"],
            "desired": {"description": "planned"},
        }), change_while_pending, preview("Administrator", capability_mode="full"),
            apply_preview, answer("ok"))
        self.assertEqual(calls[1]["status"], "failed")
        self.assertIn("conflict", str(calls[1]["error"]))
        self.assertNotIn("requires_approval", calls[2]["result"])
        self.assertEqual(calls[3]["result"]["capability_mode"], "full")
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
