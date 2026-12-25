"""Exercise the migration CLI against an in-memory pre-upgrade RA API."""

import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import migrate_device_subject as migrate


class DeviceMigration(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.plan = Path(tmp.name) / "plan.json"
        self.review = Path(tmp.name) / "review.json"
        self.args = ["--ra", "https://old.example", "--owner", "用戶X", "--instance-id", "ois_a",
                     "--device", "agent-v1", "host-one", "--device", "second", "host-two"]
        self.data = {
            "identity": {"admin": True, "owner": "用戶X"},
            "oi/local": {"candidates": [{"connected": True, "instance_id": "ois_a"}]},
            "agents/agent-v1": {"id": "agent-v1", "owner": "用戶X", "revision": "r1",
                                "default_selection": [{"ref": "other:ws", "actions": ["ls"]}]},
            "agents/agent-v1/device-apps": {"items": [
                {"host": "host-one", "channel": "host-one", "online": True,
                 "enable_command": "never-export"},
                {"host": "host-omit", "channel": "host-omit", "online": True}]},
            "agents/agent-v1/capabilities": [
                {"name": "files", "ref": "local:app", "whole": False, "ready": True,
                 "host": "host-one", "actions": [{"id": "read", "name": "different"}]},
                {"name": "repo", "ref": "other:ws", "whole": True, "ready": True,
                 "host": "other", "actions": [{"id": "ls"}, {"id": "open"}]}],
            "agents/second": {"id": "second", "owner": "用戶X", "revision": "r2",
                              "allowed_selection": []},
            "agents/second/device-apps": {"items": [
                {"host": "host-two", "channel": "host-two", "online": False}]},
        }
        self.patches = []
        for mock in (patch.object(migrate, "build_opener", return_value=self),
                     patch.object(migrate.os, "environ", {"RA_ADMIN_TOKEN": "mock-token"})):
            mock.start()
            self.addCleanup(mock.stop)

    def open(self, request, timeout):
        self.assertTrue(request.full_url.startswith("https://old.example/api/"))
        self.assertEqual(request.get_header("Authorization"), "Bearer mock-token")
        path = request.full_url.split("/api/")[1]
        if request.get_method() == "PATCH":
            self.patches.append((path, json.loads(request.data)))
        else:
            self.assertEqual(request.get_method(), "GET")
        return io.BytesIO(json.dumps(self.data[path]).encode())

    def export(self):
        migrate.main(self.args + ["--output", str(self.plan), "--review-allowed", str(self.review)])

    def apply_review(self):
        migrate.main(self.args + ["--apply-allowed", str(self.review)])

    def test_export_only_includes_offline_hosts_without_querying_capabilities(self):
        self.data["agents/agent-v1/device-apps"]["items"][0]["online"] = False
        self.data.pop("agents/agent-v1/capabilities")
        with patch.object(sys, "stderr", io.StringIO()) as warnings:
            migrate.main(self.args + ["--output", str(self.plan)])
        self.assertIn("agent-v1", warnings.getvalue())
        self.assertEqual(len(json.loads(self.plan.read_bytes())["devices"]), 2)
        self.assertFalse(self.review.exists())
        self.assertEqual(self.patches, [])

    def test_exact_enrollments_and_scopes(self):
        self.export()
        self.assertEqual(self.patches, [])
        plan = json.loads(self.plan.read_bytes())
        self.assertEqual(set(plan), {"instance_id", "devices"})
        self.assertEqual(plan["instance_id"], "ois_a")
        one, two = plan["devices"]
        self.assertEqual(one, {
            "host_id": "host-one",
            "from": "e26fd62852781f9eb655a06b1f7c9b0288cf5e60c6e91371d5df02178a49134b",
            "to": "ed277f3992fb9250b703e3d2e6d41347e9545809640be7bcb5c0ad8b9d2a5ba2"})
        self.assertEqual(two["host_id"], "host-two")
        self.assertNotEqual(two["from"], one["from"])
        self.assertEqual(two["to"], one["to"])
        for file in (self.review, self.plan):
            self.assertNotIn(b"mock-token", file.read_bytes())
            self.assertNotIn(b"never-export", file.read_bytes())
        self.apply_review()
        self.assertEqual(self.patches, [("agents/agent-v1", {
            "expected_revision": "r1",
            "allowed_selection": [{"ref": "local:app", "actions": ["read"]}, {"ref": "other:ws"}],
        })])

    def test_reject_changed_revision_or_scope_and_edited_patch(self):
        self.export()
        with patch.dict(self.data["agents/agent-v1"], revision="r3"), self.assertRaises(ValueError):
            self.apply_review()
        with patch.dict(self.data["agents/agent-v1/capabilities"][0], whole=True), self.assertRaises(ValueError):
            self.apply_review()
        review = json.loads(self.review.read_bytes())
        review["agents"]["agent-v1"]["patch"]["allowed_selection"][0].pop("actions")
        self.review.write_text(json.dumps(review))
        with self.assertRaises(ValueError):
            self.apply_review()
        self.assertEqual(self.patches, [])

    def test_reject_wrong_identity_enrollment_or_incomplete_scope(self):
        for obj, change in [
            (self.data["identity"], {"admin": False}),
            (self.data["identity"], {"owner": "someone-else"}),
            (self.data["oi/local"]["candidates"][0], {"instance_id": "ois_other"}),
            (self.data["agents/second"], {"owner": "other"}),
            (self.data["agents/second/device-apps"]["items"][0], {"host": "host-missing"}),
            (self.data["agents/agent-v1/device-apps"]["items"][0], {"online": False}),
            (self.data["agents/agent-v1/capabilities"][1], {"ref": "missing-default"}),
        ]:
            with self.subTest(change=change), patch.dict(obj, change), self.assertRaises(ValueError):
                self.export()
        self.args.extend(["--device", "third", "host-one"])
        with self.assertRaises(ValueError):
            self.export()
        self.assertFalse(self.plan.exists())
        self.assertFalse(self.review.exists())
        self.assertEqual(self.patches, [])


if __name__ == "__main__":
    unittest.main()
