"""The distribution must require explicit, consistent grants for each publication."""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import deploy
import migrate_management

POLICY = {
    "caller_agents": ["a"],
    "agents": ["b"],
    "actions": ["inspect", "preview", "apply"],
    "operations":["agent.read","agent.update"],
    "fields": ["description"],
}


class DeploymentManagement(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.state = Path(temp.name)
        self.ois = self.state / "ois" / "ois.yaml"
        self.exports = self.state / "ra" / "exports.json"

    def init(self, **kwargs):
        deploy.initialize(
            self.state, self.state / "work", "http://127.0.0.1:25220", **kwargs
        )
        return json.loads(self.ois.read_text())

    def entries(self):
        return deploy.endpoint(
            "realm", "origin", "owner", json.loads(self.exports.read_text())
        )["entries"]

    def test_no_implicit_grant(self):
        config = self.init()
        self.assertEqual([g["app"] for g in config["instance_grants"]], ["code-mode"])
        self.assertNotIn("services", config)
        self.assertEqual(self.entries(), [])
        self.assertIn("redis_url_env", config["core"]["peers"]["ra-main"])
        with self.assertRaises(ValueError):
            self.init(management=POLICY)
        self.assertEqual(self.init(), config)

    def test_first_publication_survives_restart(self):
        config = self.init(management=POLICY)
        self.assertEqual(self.init(), config)
        self.assertFalse((self.state/"ois/home-token").exists())
        peer = config["core"]["peers"]["ra-main"]
        self.assertTrue(peer["forward_caller"])
        self.assertNotIn("redis_url_env", peer)
        entries = self.entries()
        self.assertEqual(len(entries), len(POLICY["actions"]))
        for item in entries:
            source = item["expected_source"]
            grant, = [g for g in config["instance_grants"]
                      if (g["channel"], g["app"]) == (source["channel"], source["app"])]
            self.assertEqual(item["action"], source["action"])
            self.assertIn(item["action"], grant["actions"])
            self.assertEqual(item["instance_ref"], deploy.local_ref(source["channel"], source["app"]))
            self.assertEqual(item["principal"], "consumer:" + item["instance_ref"] + ":" + grant["access"]["credential_env"])
            if source["app"] == "remote-agent":
                self.assertIn(item["action"], POLICY["actions"])
                self.assertEqual(item["caller_peer"], "ra-main")
                for field in ("caller_agents", "fields", "agents"):
                    self.assertEqual(item[field], POLICY[field])
        with self.assertRaises(ValueError):
            self.init(management={**POLICY, "caller_agents": ["other"]})

    def test_existing_ois_cannot_supply_a_missing_publication_policy(self):
        config = self.init()
        self.exports.unlink()
        config["instance_grants"].append({"app": "ra-home", "access": {"credential_env": "OI_ACCESS"}})
        self.ois.write_text(json.dumps(config))
        for flags in ({}, {"management": POLICY}):
            with self.subTest(flags=flags):
                with self.assertRaisesRegex(ValueError, "Missing ra/exports.json"):
                    self.init(**flags)
                self.assertFalse(self.exports.exists())
                self.assertEqual(json.loads(self.ois.read_text()), config)

    def test_previous_policy_requires_explicit_conversion(self):
        self.init()
        self.exports.write_text(json.dumps({"home": "OI_ACCESS", "management": None}))
        with self.assertRaisesRegex(ValueError, "migrate_management"):
            self.init()
        with self.assertRaisesRegex(ValueError, "migrate_management"):
            self.entries()

    def test_missing_ois_configuration_is_not_regenerated_on_restart(self):
        self.init(management=POLICY)
        self.ois.unlink()
        with self.assertRaisesRegex(ValueError, "Missing ois/ois.yaml"):
            self.init()
        self.assertFalse(self.ois.exists())

    def test_inconsistent_ois_binding_is_rejected_without_rewriting_it(self):
        config = self.init(management=POLICY)
        next(g for g in config["instance_grants"] if g["app"] == "remote-agent")["access"]["credential_env"] = "other"
        self.ois.write_text(json.dumps(config))
        with self.assertRaisesRegex(ValueError, "does not match ois/ois.yaml"):
            self.init()
        self.assertEqual(json.loads(self.ois.read_text()), config)

    def test_management_requires_a_matching_trusted_peer_on_restart(self):
        config = self.init(management=POLICY)
        del config["core"]["peers"]["ra-main"]["forward_caller"]
        self.ois.write_text(json.dumps(config))
        with self.assertRaisesRegex(ValueError, "does not match ois/ois.yaml"):
            self.init()

    def test_pinned_sources_only_go_to_mutation_plans(self):
        pins = {"example": {"1.0": "1" * 64}}
        self.init(
            management={
                **POLICY,
                "read_fields": ["description"],
                "operations": ["agent.read","runtime.install_plugin"],
                "packages": ["example"],
                "source_digests": pins,
            }
        )
        read, preview, install = self.entries()
        self.assertEqual(preview["source_digests"], pins)
        self.assertEqual(read["read_fields"], ["description"])
        self.assertNotIn("source_digests", read)
        self.assertEqual(install["source_digests"], pins)

    def test_offline_conversion_preserves_limits_and_verifies_backup(self):
        config = self.init(management=POLICY)
        original = {"management": {"actions": ["create_agent","preview_agent","get_agent"],
                                     "agents":["b"],"caller_agents":["a"],"fields":["description"]},
                    "home":"OI_HOME"}
        self.exports.write_text(json.dumps(original))
        grant, = [g for g in config["instance_grants"] if g["app"]=="remote-agent"]
        grant["actions"] = original["management"]["actions"]
        config["instance_grants"].append({"app":"ra-home", "channel":"ra-main",
            "access":{"credential_env":"OI_HOME"}, "actions":["list_directory","read_file","write_file"]})
        self.ois.write_text(json.dumps(config))
        env=self.state/"ois/env.json"
        env.write_text(json.dumps({**json.loads(env.read_text()), "OI_HOME":"removed"}))
        marker=self.state/"ois/home-token"
        marker.write_text("removed")
        self.assertEqual(migrate_management.migrate(self.state)["status"],"planned")
        self.assertTrue(marker.exists())
        report=migrate_management.migrate(self.state,apply=True)
        self.assertEqual(report["status"],"migrated")
        self.assertEqual(json.loads((Path(report["backup"])/"ra/exports.json").read_text()), original)
        self.assertFalse(marker.exists())
        self.assertNotIn("OI_HOME",json.loads(env.read_text()))
        self.assertEqual([grant["app"] for grant in self.init()["instance_grants"]], ["code-mode","remote-agent"])
        migrated=json.loads(self.exports.read_text())["management"]
        self.assertEqual(migrated["operations"],["agent.create","agent.read","agent.update"])
        self.assertEqual(migrated["preview_only"],["agent.update"])
        self.assertEqual(migrated["delegate"]["allowed_selection"],[])
        self.assertEqual(migrate_management.migrate(self.state,apply=True)["status"],"current")

    def test_every_previous_action_translates_to_known_scopes(self):
        previous = list(migrate_management.PREVIOUS)
        self.assertEqual(len(previous), 28)
        on_disk=migrate_management.convert({"caller_agents":["a"],"actions":previous})
        # Old policies never delegated tool requests. Upgrading must not grant them.
        self.assertEqual(set(on_disk["actions"]), deploy.MANAGEMENT_ACTIONS - {"access"})
        self.assertNotIn("capability.acquire", on_disk["operations"])
        self.assertFalse(set(on_disk["operations"])-deploy.MANAGEMENT_OPERATIONS)

    def test_policy_requires_specific_actions_and_credentials(self):
        for change in (
            {"caller_agents": []},
            {"caller_agents": ["*"]},
            {"actions": ["admin"]},
            {"actions": ["inspect", "inspect"]},
            {"operations": ["unknown"]},
            {"actions": ["apply"]},
            {"fields": "description"},
            {"allow_created_agents": 1},
            {"service_principal": True},
            {"owner": "other"},
            {"delegate": {"owner": "other"}, "operations": ["agent.create"]},
            {"delegate": {"workspace_policy": "all"}},
            {"actions": ["install_plugin"]},
            {"source_digests": {"none": {"1": "0" * 64}}},
        ):
            with (
                self.subTest(change=change),
                self.assertRaises((TypeError, ValueError)),
            ):
                deploy.management_policy({**POLICY, **change})


if __name__ == "__main__":
    unittest.main()
