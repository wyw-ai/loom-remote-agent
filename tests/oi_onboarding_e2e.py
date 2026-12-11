"""Test URL-only onboarding, scoped pairing, and native HTTP dispatch with real OIS/OIC.

Run with --ois, --oic and --filesystem (path to the installed filesystem app.yaml).
Pass --browser to drive local discovery and service approval through the two Web UIs.
LOOM_TEST_BIN can select the Remote Agent binary; the model uses a local fixture.
"""

import argparse
import json
import os
import secrets
import subprocess
import tempfile
import threading
from contextlib import ExitStack
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from harness import Instance, free_port
from oi_workspace_e2e import Model, eventually, launch, write


def request(url, data=None, token=None):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    req = Request(url, data=None if data is None else json.dumps(data).encode(), headers=headers)
    with urlopen(req, timeout=10) as response:
        return json.load(response)


def run(args, folder, stack):
    origin = f"http://127.0.0.1:{free_port()}"
    admin_key = secrets.token_urlsafe(24)
    env = dict(os.environ, OI_TEST_ADMIN=admin_key, OI_TEST_CHANNEL=secrets.token_urlsafe(24),
               OI_TEST_PRIVATE=secrets.token_urlsafe(24))
    root = folder / "files"
    root.mkdir()
    marker = secrets.token_hex(12)
    (root / "hello.txt").write_text(marker, encoding="utf-8")
    def service(action, private=False):
        return {"actions": [{"name": action, "source": {"channel": "channel-a", "app": "filesystem", "action": action}}],
                "access": {"credential_env": "OI_TEST_PRIVATE"} if private else {}, "publish": {"mcp": False}}
    write(folder / "ois.yaml", {"version": 1, "state_dir": "./server",
          "server": {"listen": origin.split("//")[1], "public_url": origin, "data_file": "./server/config.json"},
          "admin": {"token_env": "OI_TEST_ADMIN"},
          "channels": {"channel-a": {"expected_host_id": "host-a", "credential_env": "OI_TEST_CHANNEL"}},
          "services": {"public-files": service("list_directory"), "private-files": service("read_file", True),
                       "ungranted-files": service("find_files", True)}})
    write(folder / "oic.yaml", {"version": 1, "state_dir": "./client", "host": {"id": "host-a", "name": "Host A"},
          "channel": {"id": "channel-a"}, "ois": {"url": origin, "credential_env": "OI_TEST_CHANNEL"},
          "app_config": {"filesystem": {"root": str(root), "read_only": True}}})
    launch(stack, args.ois, folder / "ois.yaml", env, folder)
    marker_doc = eventually(lambda: request(origin + "/.well-known/loom-oi"))
    assert marker_doc["product"] == "loom-oi" and marker_doc["instance_id"], marker_doc
    launch(stack, args.oic, folder / "oic.yaml", env, folder)
    ctl = [str(args.oic), "--config", str(folder / "oic.yaml")]
    eventually(lambda: subprocess.run(ctl + ["status"], env=env, capture_output=True, timeout=4).returncode == 0)
    subprocess.run(ctl + ["load", str(args.filesystem)], env=env, capture_output=True, timeout=35, check=True)
    public = eventually(lambda: next((s for s in request(origin + "/api/v1/consumer/services")["services"]
                                      if s["id"] == "public-files" and s["actions"]), None))
    assert public["actions"][0]["name"] == "list_directory"
    catalog = request(origin + "/api/v1/consumer/services")
    assert [s["id"] for s in catalog["services"]] == ["public-files"] and catalog["requires_pairing"]
    try:
        request(origin + "/api/v1/exec", {"service": "private-files", "action": "read_file",
                                         "arguments": {"path": "hello.txt"}})
    except HTTPError as e:
        assert e.code in (401, 403), e.code
    else:
        raise AssertionError("private Service accepted anonymous call")

    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    stack.callback(model.server_close)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    stack.callback(model.shutdown)
    routes = {"test": {"base_url": f"http://127.0.0.1:{model.server_port}", "model": "fixture"}}
    ra = stack.enter_context(Instance({"LOOM_OI_LOCAL_URL": origin, "LOOM_DEFAULT_MODEL": "test",
                                      "LOOM_MODEL_ROUTES": json.dumps(routes)}))
    def admin(method, path, body=None):
        return ra.api(method, path, body, token="admin-token")
    hints = admin("GET", "oi/local")["candidates"]
    assert any(h["url"] == origin and not h.get("connected") for h in hints), hints
    if args.browser:
        browser_env = dict(os.environ, LOOM_BROWSER_BASE=ra.base, LOOM_BROWSER_OIS=origin,
                           LOOM_BROWSER_OIS_ADMIN=admin_key, LOOM_BROWSER_SERVICE="private-files",
                           LOOM_BROWSER_PHASE="onboard")
        subprocess.run(["node", str(Path(__file__).with_name("oi_onboarding_browser.cjs"))],
                       env=browser_env, timeout=180, check=True)
    connected = admin("POST", "oi/connect", {"url": origin})
    assert connected["status"] == "connected"
    instance = connected["instance"]
    def ready():
        return {s["service"] for s in admin("GET", f"plugins/{instance}/discovery")["services"] if s["ready"]}
    def binding(services):
        groups = [f"{instance}.{service}" for service in services]
        return {"tools": [{"toolset": g} for g in groups], "grants": {"toolsets": groups}}
    admin("POST", "agents", {"id": "reader", "model": "test", **binding(["public-files"])})
    sid = ra.api("POST", "sessions", {"agent_id": "reader"})["id"]
    def invoke(service_name, action, arguments):
        model.choice = (service_name + "_" + action, arguments)
        rid = ra.send(sid, "Call " + action)["run_id"]
        finished = ra.wait(rid)
        assert finished["status"] == "completed", (finished["status"], finished.get("error"))
        records = ra.api("GET", "runs/" + rid + "/tool-calls")
        call = next(c for c in records if c.get("oi_call_id"))
        assert call["status"] == "completed" and call["oi_call_id"].startswith("call_"), call["status"]
        assert call["binding"]["transport"] == "http" and call["binding"]["service"] == service_name
        assert call["binding"]["source"] == {"channel": "channel-a", "app": "filesystem", "action": action}
        return call["result"]["structuredContent"]
    assert "hello.txt" in json.dumps(invoke("public-files", "list_directory", {}))
    if not args.browser:
        assert ready() == {"public-files"}
        grant = admin("POST", "oi/connect", {"url": origin, "authorize": True})
        assert grant["status"] == "authorization_required"
        poll = f"oi/pairings/{grant['pairing_id']}/complete"
        assert admin("POST", poll, {})["status"] == "pending"
        request(grant["verification_url"] + "/approve",
                {"user_code": grant["user_code"], "services": ["private-files"]}, admin_key)
        assert admin("POST", poll, {})["instance"] == instance
    services = ready()
    assert services == {"public-files", "private-files"}, services
    assert all(t["binding"]["service"] == "public-files" for t in ra.api("GET", "agents/reader/tools"))
    assert "hello.txt" in json.dumps(invoke("public-files", "list_directory", {}))
    reader = admin("GET", "agents/reader")
    admin("PATCH", "agents/reader", {"expected_revision": reader["revision"],
                                    **binding(["public-files", "private-files"])})
    assert invoke("private-files", "read_file", {"path": "hello.txt"})["text"] == marker
    ra.stop()
    ra.start()
    assert admin("POST", "oi/connect", {"url": origin + "/"})["instance"] == instance
    assert invoke("private-files", "read_file", {"path": "hello.txt"})["text"] == marker
    print("Local discovery, one connection, scoped approval, agent grants, and native HTTP filesystem calls before/after RA restart passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("ois", "oic", "filesystem"):
        parser.add_argument("--" + flag, required=True, type=lambda p: Path(p).resolve(strict=True))
    parser.add_argument("--browser", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="loom-onboard-e2e-") as folder, ExitStack() as stack:
        run(args, Path(folder), stack)
