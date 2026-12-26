"""Run with LOOM_TEST_BIN and the same browser settings as webui_login_e2e.py.
Only the temporary RA and loopback GitHub fixture receive requests.
"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import threading
from urllib.error import HTTPError

from harness import Instance

PATH = "connected-accounts/github"
CONTROL = "server-only-fake-control-key-0000000000"


class GitHubFixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert self.headers.get("Authorization") == "Bearer " + CONTROL
        self.server.calls.append((self.path, request))
        if self.path == "/v1/login":
            if request == {"method": "device"}:
                self.server.mode = "pending"
                self.server.polls = 0
            else:
                assert request == {"method": "gh_cli", "confirm": True}
                self.server.mode = "gh_cli"
        elif self.path == "/v1/logout":
            self.server.mode = "anonymous"
        elif self.path == "/v1/poll":
            self.server.polls += 1
            if self.server.polls == 2:
                self.server.mode = "github_app"
        else:
            assert self.path == "/v1/status"
        mode = self.server.mode
        connected = mode in {"gh_cli", "github_app"}
        data = dict(mode=mode if connected else "anonymous", authenticated=connected,
                    login="cli-user" if mode == "gh_cli" else "app-user" if connected else "",
                    methods=["device", "gh_cli"], gh_login="cli-user", pending=mode == "pending",
                    token=CONTROL, device_code="server-only-fake-device-code")
        if mode == "pending":
            data.update(user_code="ABCD-1234", verification_uri="https://github.com/login/device",
                        interval=1, expires_in=120)
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def run():
    with ThreadingHTTPServer(("127.0.0.1", 0), GitHubFixture) as broker:
        broker.mode = "anonymous"
        broker.calls = []
        threading.Thread(target=broker.serve_forever, daemon=True).start()
        settings = [{"owner": "qa", "base_url": f"http://127.0.0.1:{broker.server_port}",
                     "token_env": "TEST_GH_CONTROL"}]
        with Instance({"LOOM_ROLE": "api", "LOOM_EVENT_BUS": "local",
                       "LOOM_GITHUB_ACCOUNTS": json.dumps(settings), "TEST_GH_CONTROL": CONTROL}) as app:
            assert "/api/" + PATH in app.api("GET", "openapi.json")["paths"]
            assert "/api/" + PATH not in app.api("GET", "openapi.json", token="source-token")["paths"]
            for token in ("other-token", "inspector-token"):
                assert app.api("GET", PATH, token=token)["configured"] is False
            for token, endpoint, payload, status in [
                ("source-token", PATH, None, 403),
                ("other-token", PATH + "/logout", {}, 503),
                ("user-token", PATH + "/login", {"method": "gh_cli"}, 400),
                ("admin-token", PATH + "/login", {"method": "device", "owner": "other"}, 400),
                ("user-token", PATH + "?subject=reviewer", None, 400),
            ]:
                try:
                    app.api("GET" if payload is None else "POST", endpoint, payload, token=token)
                except HTTPError as error:
                    assert error.code == status
                    error.close()
                else:
                    raise AssertionError(endpoint)
            assert not broker.calls
            app.api("POST", "agents", {"id": "blank"})
            before = app.api("GET", "agents/blank/tools")
            subprocess.run(["node", str(Path(__file__).with_name("github_account_browser.cjs"))],
                           env={**os.environ, "LOOM_BROWSER_BASE": app.base}, check=True)
            assert broker.mode == "anonymous"
            assert [body for path, body in broker.calls if path == "/v1/login"] == [
                {"method": "device"}, {"method": "device"}, {"method": "gh_cli", "confirm": True}]
            assert app.api("GET", "agents/blank/tools") == before
        broker.shutdown()


if __name__ == "__main__":
    run()
