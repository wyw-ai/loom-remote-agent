"""Local Loom Login flow. No production services, credentials or profiles."""

import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import re
import secrets
import sqlite3
import threading
import unittest
from urllib.parse import parse_qs, urlencode, urlsplit

from harness import Instance


def get(url, **headers):
    target = urlsplit(url)
    connection = HTTPConnection(target.netloc, timeout=15)
    try:
        connection.request("GET", target.path + ("?" + target.query if target.query else ""), headers=headers)
        response = connection.getresponse()
        return response.status, response.headers, response.read()
    finally:
        connection.close()


class Issuer(BaseHTTPRequestHandler):
    """Emulate an already signed-in OIS on a different browser site."""

    def log_message(self, *_):
        pass

    def do_GET(self):
        target = urlsplit(self.path)
        if target.path != "/loom-login/authorize":
            return self.send_error(404)
        params = parse_qs(target.query, strict_parsing=True)
        code = secrets.token_hex(32)
        self.server.challenges[code] = params["code_challenge"][0]
        self.send_response(303)
        query = urlencode({"code": code, "state": params["state"][0]})
        self.send_header("Location", self.server.callback + "?" + query)
        self.end_headers()

    def do_POST(self):
        self.server.posts.append(self.path)
        if self.path != "/loom-login/exchange":
            return self.send_error(404)
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        verifier = data.pop("code_verifier")
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
        if (
            not re.fullmatch("[0-9a-f]{64}", verifier)
            or self.server.challenges.pop(data.pop("code"), None) != challenge
            or data != {"client_id": "ra", "client_secret": "fixture-secret", "redirect_uri": self.server.callback}
        ):
            return self.send_error(400)
        if self.server.redirect:
            self.send_response(307)
            self.send_header("Location", "/forbidden")
        else:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
        self.end_headers()
        # Remote names and privilege claims never select the local account.
        self.wfile.write(json.dumps({"actor": self.server.actor, "name": "admin", "admin": True}).encode())


class LoginFixture:
    def __init__(self):
        self.app = Instance({"LOOM_ROLE": "api", "LOOM_EVENT_BUS": "local"}, start=False)
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Issuer)
        self.server.callback = self.app.base + "/api/loom-login/callback"
        self.server.redirect = False
        self.server.posts = []
        self.server.challenges = {}
        self.issuer = f"http://localhost:{self.server.server_port}"
        self.server.actor = {"issuer": self.issuer, "subject": "alice"}
        self.config = {
            "issuer": self.issuer, "client_id": "ra", "client_secret": "fixture-secret",
            "origin": self.app.base, "users": {"alice": "alice-ra"},
        }
        self.app.env["LOOM_LOGIN_JSON"] = json.dumps(self.config)
        auth = json.loads(self.app.env["LOOM_AUTH_JSON"])
        auth["mapped-token"] = {"owner": "qa", "subject": "alice-ra", "display_name": "Alice"}
        self.app.env["LOOM_AUTH_JSON"] = json.dumps(auth)

    def __enter__(self):
        threading.Thread(target=self.server.serve_forever, args=(0.02,), daemon=True).start()
        return self

    def __exit__(self, *args):
        self.app.__exit__(*args)
        self.server.shutdown()
        self.server.server_close()


class LoomLogin(unittest.TestCase):
    def setUp(self):
        self.site = self.enterContext(LoginFixture())
        self.app = self.site.app
        self.base = self.app.base + "/api/"

    def flow(self, start="start", **headers):
        status, h, _ = get(self.base + "loom-login/" + start, **headers)
        self.assertEqual(status, 303)
        self.assertEqual(h["Cache-Control"], "no-store")
        self.assertEqual(h["Referrer-Policy"], "no-referrer")
        self.assertNotIn("fixture-secret", str(h))
        self.assertNotIn("mapped-token", str(h))
        for attr in ("Secure", "HttpOnly", "Max-Age=300", "SameSite=Lax"):
            self.assertIn(attr, h["Set-Cookie"])
        url = h["Location"]
        self.assertEqual(url.split("?")[0], self.site.issuer + "/loom-login/authorize")
        query = parse_qs(urlsplit(url).query)
        self.assertEqual(query.pop("redirect_uri"), [self.site.server.callback])
        self.assertEqual(query.pop("client_id"), ["ra"])
        self.assertEqual(query.pop("code_challenge_method"), ["S256"])
        self.assertRegex(query.pop("code_challenge")[0], "^[a-zA-Z0-9_-]{43}$")
        self.assertRegex(query.pop("state")[0], "^[a-f0-9]{64}$")
        self.assertFalse(query)
        return get(url)[1]["Location"], h["Set-Cookie"].split(";")[0]

    def test_binding_replay_and_local_authority(self):
        self.app.start()
        self.assertEqual(json.loads(get(self.base + "loom-login/status")[2]), {"enabled": True, "origin": self.app.base})
        self.assertEqual(get(self.base + "loom-login/start", **{"Sec-Fetch-Site": "cross-site"})[0], 403)
        callback, cookie = self.flow()
        other_callback, other_cookie = self.flow()
        for url, supplied in [(callback, ""), (callback, other_cookie), (other_callback, cookie)]:
            self.assertEqual(get(url, Cookie=supplied)[1]["Location"], "/webui/?loom_login=failed")
        self.assertFalse(self.site.server.posts)
        with ThreadPoolExecutor(2) as pool:
            responses = list(pool.map(lambda _: get(callback, Cookie=cookie)[1], range(2)))
        self.assertCountEqual([r["Location"] for r in responses], ["/webui/?loom_login=ok", "/webui/?loom_login=failed"])
        self.assertEqual(self.site.server.posts, ["/loom-login/exchange"])
        success = next(r for r in responses if r["Location"].endswith("=ok"))
        self.assertNotIn("mapped-token", str(success))
        self.assertNotIn("fixture-secret", str(success))
        session = success["Set-Cookie"].split(";")[0]
        self.assertIn("SameSite=Strict", success["Set-Cookie"])
        self.assertIn("HttpOnly", success["Set-Cookie"])
        restore = {"Cookie": session, "X-Loom-WebUI": "restore"}
        marker = json.loads(get(self.base + "webui/session", **restore)[2])["session"]
        authenticated = {**restore, "X-Loom-WebUI": marker}
        identity = json.loads(get(self.base + "identity", **authenticated)[2])
        self.assertEqual(identity, self.app.api("GET", "identity", token="mapped-token"))
        self.assertEqual(identity["actor"], self.site.server.actor)
        self.assertEqual(identity["owner"], "qa")
        self.assertEqual(identity["subject"], "alice-ra")
        self.assertFalse(identity["admin"] or identity["approve"])
        self.assertTrue(identity["loom_login"])
        self.assertEqual(get(self.base + "catalog/packages", **authenticated)[0], 403)
        self.assertEqual(get(self.base + "identity", **authenticated, **{"Sec-Fetch-Site": "cross-site"})[0], 401)
        # A cross-site return carries only the Lax flow cookie. Rotation must
        # still invalidate the Strict session supplied at the start.
        callback, cookie = self.flow(Cookie=session)
        replacement = get(callback, Cookie=cookie)[1]["Set-Cookie"].split(";")[0]
        self.assertNotEqual(replacement, session)
        self.assertEqual(get(self.base + "identity", **authenticated)[0], 401)
        restore["Cookie"] = replacement
        self.assertTrue(json.loads(get(self.base + "webui/session", **restore)[2])["session"])
        self.app.stop()
        self.app.env["LOOM_LOGIN_JSON"] = json.dumps({**self.site.config, "users": {"bob": "alice-ra"}})
        self.app.start()
        self.assertIsNone(json.loads(get(self.base + "webui/session", **restore)[2])["session"])

    def test_expiry_identity_mismatch_and_exchange_redirect(self):
        self.app.start()
        callback, cookie = self.flow()
        with sqlite3.connect(self.app.home / "state" / "loom.db") as db:
            db.execute("UPDATE webui_logins SET expires=unixepoch()")
        db.close()
        self.assertEqual(get(callback, Cookie=cookie)[1]["Location"], "/webui/?loom_login=failed")
        self.assertFalse(self.site.server.posts)
        for issuer, subject, redirect in [
            (self.site.issuer, "unmapped", False),
            (self.site.issuer + ".other", "alice", False),
            (self.site.issuer, "alice", True),
        ]:
            self.site.server.actor = {"issuer": issuer, "subject": subject}
            self.site.server.redirect = redirect
            callback, cookie = self.flow()
            response = get(callback, Cookie=cookie)[1]
            self.assertEqual(response["Location"], "/webui/?loom_login=failed")
            self.assertNotIn("__Host-loom-webui=", str(response))
        self.assertEqual(self.site.server.posts, ["/loom-login/exchange"] * 3)

    def test_configuration_and_standalone(self):
        auth = json.loads(self.app.env["LOOM_AUTH_JSON"])
        auth["source-token"]["subject"] = "source-only"
        auth["duplicate"] = {"owner": "qa", "subject": "reviewer"}
        self.app.env["LOOM_AUTH_JSON"] = json.dumps(auth)
        for override in [
            {"issuer": "http://example.com"}, {"origin": "http://example.com"},
            {"issuer": "https://example.com/other"}, {"users": {"alice": "qa"}},
            {"users": {"alice": "source-only"}}, {"users": {"alice": "reviewer"}},
            {"users": {"alice": "alice-ra", "bob": "alice-ra"}},
        ]:
            self.app.env["LOOM_LOGIN_JSON"] = json.dumps({**self.site.config, **override})
            with self.subTest(override=override), self.assertRaises(RuntimeError):
                self.app.start()
        self.app.env["LOOM_LOGIN_JSON"] = json.dumps(self.site.config).replace(
            '"alice": "alice-ra"', '"alice": "qa", "alice": "alice-ra"'
        )
        with self.assertRaises(RuntimeError):
            self.app.start()
        del self.app.env["LOOM_LOGIN_JSON"]
        self.app.start()
        self.assertEqual(json.loads(get(self.base + "loom-login/status")[2]), {"enabled": False})
        self.assertEqual(get(self.base + "loom-login/start")[0], 404)
        self.assertFalse(self.app.api("GET", "identity", token="mapped-token")["loom_login"])


if __name__ == "__main__":
    unittest.main()
