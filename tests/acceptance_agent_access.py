"""Exercise the same named-source provisioning path as the RA launcher."""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from urllib.error import HTTPError

from harness import Instance

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import deploy


class EventAccess(unittest.TestCase):
    def test_named_source_only_marks_its_own_event(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            app = Instance(start=False)
            speaker = dict(owner="qa", source="example", conversation="c", sender="person")
            app.env.update(LOOM_OI_LOCAL_OWNER="qa", LOOM_EVENT_SOURCES="example,another",
                           LOOM_ACCESS_AUTHORITY_JSON=json.dumps([speaker]))
            initial = app.env.copy()
            deploy.bind_event_sources(root, app.env)
            header = (root / "source-example.header").read_text()
            access = header.removeprefix("Authorization: Bearer ")
            self.assertNotEqual(header, (root / "source-another.header").read_text())
            self.assertEqual(json.loads(app.env["LOOM_AUTH_JSON"])[access],
                             dict(owner="qa", source=True, source_id="example"))
            self.assertEqual(json.loads(app.env["LOOM_ACCESS_AUTHORITY_JSON"]), [speaker])
            again = initial.copy()
            deploy.bind_event_sources(root, again)
            self.assertEqual(again["LOOM_AUTH_JSON"], app.env["LOOM_AUTH_JSON"])
            with app.start():
                event = {"source": "example", "content": "yes", "_trusted_origin": "spoof",
                         "metadata": {"conversation_id": "c", "origin_messages": [
                             {"id": "m1", "sender": "person", "text": "yes"}]}}
                normal = app.api("POST", "events", event, "admin-token", "normal")
                self.assertNotIn("_trusted_origin", normal)
                actual = app.api("POST", "events", event, access, "trusted")
                self.assertEqual(actual.get("_trusted_origin"), "example")
                with self.assertRaises(HTTPError) as failure:
                    app.api("POST", "events", dict(event, source="another"), access, "mismatch")
                failure.exception.close()
                with self.assertRaises(HTTPError) as failure:
                    app.api("GET", "agents/assistant/access", token=access)
                failure.exception.close()

    def test_reject_duplicate_reserved_and_path_names(self):
        with tempfile.TemporaryDirectory() as directory:
            for ids in ["foo,foo", "foo,../foo", "user", "loom", "chat", "a,,b"]:
                with self.assertRaises(ValueError):
                    deploy.bind_event_sources(Path(directory), dict(
                        LOOM_EVENT_SOURCES=ids, LOOM_AUTH_JSON="{}", LOOM_OI_LOCAL_OWNER="qa"))
            self.assertFalse(list(Path(directory).iterdir()))

    def test_only_exact_local_speakers_and_no_tool_or_phrase_policy(self):
        speaker = dict(owner="qa", source="example", conversation="c", sender="person")
        with tempfile.TemporaryDirectory() as directory:
            for bad in [speaker, [{}], [dict(speaker, owner="other")],
                        [dict(speaker, source="elsewhere")], [dict(speaker, sender="*")],
                        [dict(speaker, conversation=" ")], [dict(speaker, actions=["read"])],
                        [dict(speaker, responses=["yes"])]]:
                with self.subTest(authorities=bad), self.assertRaises(ValueError):
                    deploy.bind_event_sources(Path(directory), dict(
                        LOOM_EVENT_SOURCES="example", LOOM_AUTH_JSON="{}", LOOM_OI_LOCAL_OWNER="qa",
                        LOOM_ACCESS_AUTHORITY_JSON=json.dumps(bad)))
            self.assertFalse(list(Path(directory).iterdir()))
