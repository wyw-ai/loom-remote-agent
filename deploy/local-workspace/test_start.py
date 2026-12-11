import ipaddress
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import start


class LocalWorkspaceTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.state = Path(temp.name) / "state"
        self.state.mkdir()
        self.bundle = Path(temp.name) / "bundle"
        for file in ("ois", "oic", "start.sh", "oic.yaml", "Dockerfile",
                     "apps/filesystem/app.yaml", "apps/shell/app.yaml", "apps/skills/app.yaml"):
            path = self.bundle / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
        self.project = self.state / "project"
        self.network = ipaddress.ip_network("172.30.249.0/28")

    def test_manifest_and_credentials(self):
        # Compose and file ownership are host dependencies. Exercise the actual
        # configuration, credential generation and RA environment handoff.
        params = ["start.py", "--bundle", str(self.bundle),
                  "--state-dir", str(self.state), "--owner", "local-admin", "--subnet", str(self.network)]
        with patch("sys.argv", params), patch.object(os, "geteuid", return_value=0, create=True), \
                patch.object(os, "umask"), patch.object(start, "state_directory"), \
                patch.object(start, "directory"), patch.object(start.subprocess, "run") as run, \
                patch.object(start, "wait_for_workspace", return_value="ois_abc"), patch("builtins.print"):
            start.main()
            server = start.read_env(self.state / "ois.env")
            client = start.read_env(self.state / "oic.env")
            native = start.read_env(self.state / "ra.env")
            manifest = json.loads((self.state / "compose.yaml").read_text())
            config = json.loads((self.state / "ois.yaml").read_text())
            self.assertEqual(client, {start.CHANNEL: server[start.CHANNEL]})
            self.assertEqual(len(set(server.values())), 3)
            self.assertEqual(native, {
                "LOOM_OI_LOCAL_URL": "http://127.0.0.1:25220", start.IDENTITY: "ois_abc",
                "LOOM_OI_LOCAL_WORKSPACE_TOKEN": server[start.WORKSPACE], start.OWNER: "local-admin",
            })
            if os.name == "posix":
                for name in ("ois.env", "oic.env", "ra.env"):
                    self.assertEqual((self.state / name).stat().st_mode & 0o777, 0o600)
            for secret in server.values():
                self.assertNotIn(secret, repr((manifest, config, run.call_args)))
            self.assertEqual(config["server"]["host_loopback_peer"],
                             manifest["networks"]["default"]["ipam"]["config"][0]["gateway"])
            self.assertEqual(manifest["services"]["ois"]["ports"], ["127.0.0.1:25220:25100"])
            self.assertNotIn("ports", manifest["services"]["oic"])
            self.assertEqual(start.credentials(self.state), server[start.WORKSPACE])
            self.assertEqual(start.read_env(self.state / "ois.env"), server)

    def test_identity_mismatch_does_not_send_token(self):
        (self.state / "ois-data").mkdir()
        (self.state / "ois-data/ois-state.json").write_text('{"instance_id":"ois_123"}')
        response = {"product": "loom-oi", "protocol": "loom-oi-connect.v1", "instance_id": "ois_other"}
        with patch.object(start, "get_json", return_value=response) as get:
            with self.assertRaises(SystemExit):
                start.wait_for_workspace(self.state, 25220, "private", "ois_123")
            get.assert_called_once_with(25220, "/.well-known/loom-oi")

    def test_auto_subnet_skips_large_networks_and_partial_overlap(self):
        networks = [
            {"IPAM": {"Config": [{"Subnet": "172.20.0.0/14"}, {"Subnet": "fd00::/64"}]}},
            {"IPAM": {"Config": [{"Subnet": "172.16.0.0/14"}, {"Subnet": "172.24.0.4/30"}]}},
            {"IPAM": {"Config": None}},
        ]
        with patch.object(start.subprocess, "check_output", side_effect=["abc\ndef\nghi\n", json.dumps(networks)]) as call:
            self.assertEqual(str(start.select_subnet(self.state, None)), "172.24.0.16/28")
            self.assertEqual(call.call_args_list[0].args[0], ["docker", "network", "ls", "-q"])
            self.assertEqual(call.call_args_list[1].args[0], ["docker", "network", "inspect", "abc", "def", "ghi"])

    def test_reuse_after_success_and_reselect_after_failed_network_creation(self):
        saved = {"name": "loom-workspace-test", "networks": {"default": {
            "ipam": {"config": [{"subnet": str(self.network)}]},
        }}}
        (self.state / "compose.yaml").write_text(json.dumps(saved))
        with patch.object(start, "docker_subnets", return_value=[ipaddress.ip_network("172.30.0.0/16")]) as scan:
            self.assertNotEqual(start.select_subnet(self.state, None), self.network)
            (self.state / "ra.env").touch()
            self.assertEqual(start.select_subnet(self.state, None), self.network)
            explicit = ipaddress.ip_network("10.55.55.0/24")
            self.assertEqual(start.select_subnet(self.state, explicit), explicit)
            scan.assert_called_once_with(saved["name"])

    def test_no_available_network(self):
        with patch.object(start, "docker_subnets", return_value=sorted(start.PRIVATE_RANGES)):
            with self.assertRaisesRegex(SystemExit, "No free private"):
                start.select_subnet(self.state, None)

    def test_workspace_cannot_mount_the_credentials(self):
        with self.assertRaises(SystemExit):
            start.prepare(self.state, self.bundle, self.state.parent, 25220, self.network)

    def test_replacement_project_is_rejected(self):
        previous = {"services": {"oic": {"volumes": [{"target": "/workspace", "source": "original"}]}}}
        (self.state / "compose.yaml").write_text(json.dumps(previous))
        with patch.object(start, "state_directory"), self.assertRaisesRegex(SystemExit, "project mount"):
            start.prepare(self.state, self.bundle, self.project, 25220, self.network)


if __name__ == "__main__":
    unittest.main()
