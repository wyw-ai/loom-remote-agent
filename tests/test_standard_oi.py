"""Pair only a fresh RA, using an isolated OIS consumer catalog."""
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
import sys
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import deploy
import standard_oi


def row(app, ref, *actions):
    return dict(app=app, id=ref, channel="server", host_id="server", ready=True, actions=[
        dict(name=name, inputSchema={"type": "object"}, host="server",
             source=dict(app=app, channel="server", action=name)) for name in actions
    ])


def workspace(wid):
    entry = row("workspace-manager", "workspace-manager-" + wid, "read_file", "write_file",
                "exec_command", "list_skills", "directory_info")
    entry.update(revision="rev", metadata=dict(workspace_id=wid, manager_ref="workspace-manager",
                 binding_revision="rev", capabilities=["loom.workspace.v1"], alias="local"))
    for action, app in zip(entry["actions"], ("files", "files", "shell", "skills")):
        action["source"]["app"] = app + "-" + wid
    return entry


class StandardOI(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.identity = "ois_1"
        self.redirect = False
        self.seen = []
        self.mode = row("code-mode", "inst-c", "execute")
        self.app = row("loom-devops", "inst-d", "inspect", "apply", "later")
        self.wid = "ws_" + "1" * 32
        self.project = workspace(self.wid)
        self.projects = [self.project, workspace("ws_" + "2" * 32)]
        self.cursor = "second"
        self.refuse = False
        self.file = self.root / "ra-connection.json"
        test = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                auth = self.headers.get("Authorization")
                target = self.headers.get("Loom-Expected-Instance")
                test.seen.append((self.path, auth, target))
                if test.redirect:
                    self.send_response(302)
                    self.send_header("Location", "/unexpected")
                    self.end_headers()
                    return
                if self.path == "/.well-known/loom-oi":
                    doc = dict(product="loom-oi", protocol="loom-oi-connect.v1", instance_id=test.identity)
                elif test.refuse or auth != "Bearer consumer-only" or target != test.identity:
                    self.send_error(403, "never show consumer-only")
                    return
                elif self.path == "/api/v1/consumer/instances?limit=50":
                    doc = dict(instance_id=test.identity, instances=[test.mode], next_cursor=test.cursor)
                elif self.path == "/api/v1/consumer/instances?limit=50&cursor=second":
                    doc = dict(instance_id=test.identity, instances=[test.app, *test.projects])
                else:
                    self.send_error(404)
                    return
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps(doc).encode())

            def log_message(self, *_):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .02}, daemon=True).start()
        self.addCleanup(server.shutdown)
        self.conn = dict(version=1, origin=f"http://127.0.0.1:{server.server_port}",
                         instance_id=self.identity, realm="dev", executor_ref="inst-c",
                         devops_ref="inst-d", consumer_token="consumer-only", link_key="local-link",
                         redis_url="redis://127.0.0.1:6379", actions=["inspect", "apply"])
        self.file.write_text(json.dumps(self.conn), "utf8")
        self.file.chmod(0o600)

    def test_scoped_grants_and_reuse(self):
        env = standard_oi.from_file(self.file, "qa")
        self.assertEqual(self.seen[0], ("/.well-known/loom-oi", None, None))
        self.assertEqual(len(self.seen), 3)
        self.assertEqual(env, standard_oi.environment(**self.conn, owner="qa"))
        self.assertEqual(json.loads(env["LOOM_AGENT_DEFAULTS_JSON"]), {"qa": {"initial_apps": [
            dict(ois_instance_id="ois_1", app="loom-devops", channel="server",
                 instance_ref="inst-d", actions=["inspect", "apply"])]}})
        peer = json.loads(env["LOOM_OI_PEERS"])["ois_1"]
        self.assertEqual(peer["executor"]["instance_ref"], "inst-c")
        self.assertEqual(env[peer["consumer_token_env"]], "consumer-only")
        self.assertEqual(env[peer["key_env"]], "local-link")
        self.assertNotIn("consumer-only", env["LOOM_OI_PEERS"])

    def test_standard_project_is_only_discoverable(self):
        self.project["metadata"]["capabilities"].append("other.capability.v1")
        self.file.write_text(json.dumps(dict(self.conn, workspace_id=self.wid)), "utf8")
        env = standard_oi.from_file(self.file, "qa")
        policy = json.loads(env["LOOM_AGENT_DEFAULTS_JSON"])
        expected = json.loads(standard_oi.environment(**self.conn, owner="qa")["LOOM_AGENT_DEFAULTS_JSON"])
        expected["qa"]["discover"] = [{
            "ref": "oi-b8391b89888ea2e5:cf12f43980d17caeab48639a235b94fb832198e0fa8efc63f0cf278e14aa3e5b:" + self.wid,
            "actions": ["exec_command", "list_skills", "read_file", "write_file"],
        }]
        self.assertEqual(policy, expected)

    def test_workspace_cannot_be_substituted(self):
        for wrong in ("", "local", "ws_" + "x" * 32, "ws_" + "3" * 32):
            with self.subTest(wrong=wrong), self.assertRaises(standard_oi.ConnectionError):
                standard_oi.environment(**self.conn, workspace_id=wrong)
        for change in (dict(host_id="elsewhere"), dict(channel="other"), dict(revision="other"),
                       dict(ready=False), dict(app="other"), dict(metadata={}),
                       dict(metadata=dict(self.project["metadata"], manager_ref="other")),
                       dict(metadata=dict(self.project["metadata"], workspace_id="ws_" + "9" * 32)),
                       dict(actions=self.project["actions"][:2])):
            self.projects = [dict(self.project, **change)]
            with self.subTest(change=change), self.assertRaises(standard_oi.ConnectionError):
                standard_oi.environment(**self.conn, workspace_id=self.wid)
        self.projects = [self.project, self.project]
        with self.assertRaises(standard_oi.ConnectionError):
            standard_oi.environment(**self.conn, workspace_id=self.wid)
        self.projects.pop()
        self.project["actions"][0]["source"]["channel"] = "another"
        with self.assertRaises(standard_oi.ConnectionError):
            standard_oi.environment(**self.conn, workspace_id=self.wid)

    def test_identity_checked_before_sending_token(self):
        self.identity = "different"
        with self.assertRaisesRegex(standard_oi.ConnectionError, "identity"):
            standard_oi.from_file(self.file)
        self.redirect = True
        with self.assertRaisesRegex(standard_oi.ConnectionError, "302"):
            standard_oi.from_file(self.file)
        self.assertEqual(self.seen, [("/.well-known/loom-oi", None, None)] * 2)

    def test_no_substitution_or_new_grants(self):
        for overrides in (dict(actions=[]), dict(actions=["*"]), dict(actions=["inspect"] * 2),
                          dict(version=2), dict(channel="wrong"), dict(devops_ref="inst-another"),
                          dict(origin="http://public.example"), dict(actions=["not_allowed"])):
            with self.subTest(overrides=overrides), self.assertRaises(standard_oi.ConnectionError):
                standard_oi.environment(**{**self.conn, **overrides})
        self.refuse = True
        with self.assertRaisesRegex(standard_oi.ConnectionError, "403") as fail:
            standard_oi.from_file(self.file)
        self.assertNotIn("consumer-only", str(fail.exception))

    @unittest.skipIf(os.name == "nt", "POSIX permissions")
    def test_public_file_rejected(self):
        self.file.chmod(0o640)
        with self.assertRaisesRegex(standard_oi.ConnectionError, "private"):
            standard_oi.from_file(self.file)
        self.assertFalse(self.seen)

    def test_launcher_restarts_only_ra_without_copying_oi_credentials(self):
        for db in ("", "postgresql://invalid.example/db"):
            root = self.root / ("pg" if db else "sqlite")
            def args():
                return SimpleNamespace(state=root, role="native", bundle=self.root, workspace=None,
                                       bind="127.0.0.1:7331", reuse_oi=False, ois_port=25220,
                                       standard_oi=self.file)
            with patch.dict(os.environ, {"LOOM_DATABASE_URL": db}, clear=True), \
                    patch.object(deploy, "client") as client, patch.object(deploy, "start") as start:
                deploy.launch(args(), None)
                before = client.call_args.args[3]
                deploy.launch(args(), None)
                self.assertEqual(client.call_args.args[3], before)
                self.assertTrue(client.call_args.kwargs["verified"])
                self.assertEqual(before["LOOM_OI_LOCAL_WORKSPACE_TOKEN"], "consumer-only")
                self.assertEqual(before["LOOM_DATABASE_URL"], db)
                start.assert_not_called()
            self.assertEqual(list(root.iterdir()), [root / "ra"])
            self.assertNotIn("consumer-only", (root / "ra/env.json").read_text("utf8"))
            self.assertNotIn("local-link", (root / "ra/env.json").read_text("utf8"))


if __name__ == "__main__":
    unittest.main()
