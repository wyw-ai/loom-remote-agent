"""Run python tests/webui_login_e2e.py with a local build and Chromium.

LOOM_TEST_BIN, LOOM_PLAYWRIGHT_MODULE and LOOM_BROWSER_EXECUTABLE can select
existing installations. Neither the server HOME nor the browser profile is reused.
"""

import os
from pathlib import Path
import subprocess
import tempfile

from harness import Instance


def run():
    with Instance({"LOOM_ROLE": "api", "LOOM_EVENT_BUS": "local"}) as app:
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
                },
                check=True,
            )


if __name__ == "__main__":
    run()
