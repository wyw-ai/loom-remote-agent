"""Run python tests/webui_login_e2e.py with a local build and Chromium.

LOOM_TEST_BIN, LOOM_PLAYWRIGHT_MODULE and LOOM_BROWSER_EXECUTABLE can select
existing installations. Neither the server HOME nor the browser profile is reused.
"""

import os
from pathlib import Path
import subprocess
import tempfile

from acceptance_loom_login import LoginFixture


def run():
    with LoginFixture() as fixture:
        app = fixture.app.start()
        app.api("POST", "agents", {"id": "first-agent", "work_mode": "session"})
        target = app.api("POST", "sessions", {"agent_id": "first-agent", "title": "Pinned session"})
        app.api("POST", "sessions", {"agent_id": "first-agent", "title": "Other session"})
        app.api("POST", "agents", {"id": "second-agent"}, token="other-token")
        with tempfile.TemporaryDirectory(prefix="loom-login-profile-") as profile:
            subprocess.run(
                ["node", str(Path(__file__).with_name("webui_login_browser.cjs"))],
                env={
                    **os.environ,
                    "LOOM_BROWSER_BASE": app.base,
                    "LOOM_BROWSER_PROFILE": profile,
                    "LOOM_BROWSER_SESSION": target["id"],
                    "LOOM_BROWSER_ISSUER": fixture.issuer,
                },
                check=True,
            )


if __name__ == "__main__":
    run()
