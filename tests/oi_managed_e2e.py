"""Real OIS, OIC, Remote Agent and official Apps. Only the model is a fixture.

Pass --bundle with ois, oic and apps/{filesystem,shell,skills}/app.yaml.
LOOM_TEST_BIN optionally selects the Remote Agent executable.
"""

import argparse
import json
import os
import secrets
import shutil
import subprocess
import tempfile
import threading
from contextlib import ExitStack
from http.server import ThreadingHTTPServer
from pathlib import Path

from acceptance_internal_tools import FILES, SHELL, SKILLS, OiPeer
from harness import Instance, free_port
from oi_onboarding_e2e import request
from oi_workspace_e2e import eventually, launch, write


def run(bundle, folder, stack):
    suffix = ".exe" if os.name == "nt" else ""
    origin = f"http://127.0.0.1:{free_port()}"
    env = dict(os.environ)
    for name in ("ADMIN", "MANAGED", "LOCAL", "REMOTE"):
        env["OI_TEST_" + name] = secrets.token_hex(24)
    write(folder / "ois.yaml", {
        "version": 1, "state_dir": "./server",
        "server": {"listen": origin.split("//")[1], "public_url": origin, "data_file": "./server/config.json"},
        "admin": {"token_env": "OI_TEST_ADMIN"},
        "channels": {"channel-" + host: {"expected_host_id": host, "credential_env": "OI_TEST_" + host.upper()}
                     for host in ("local", "remote")},
        "workspaces": {"credential_env": "OI_TEST_MANAGED"},
    })
    launch(stack, bundle / ("ois" + suffix), folder / "ois.yaml", env, folder)
    marker = eventually(lambda: request(origin + "/.well-known/loom-oi"))

    def host_client(host, *projects):
        config = folder / (host + ".yaml")
        settings, labels, manifests = {}, {}, {}
        for index, project in enumerate(projects):
            root, home = folder / project, folder / (project + "-home")
            home.mkdir()
            package = root / ".agents" / "skills" / "sample"
            package.mkdir(parents=True)
            (package / "SKILL.md").write_text(
                f"---\nname: sample\ndescription: Skill for {project}\n---\nInstructions for {project}.\n",
                encoding="utf-8",
            )
            for app, options in {
                "filesystem": {"root": str(root), "read_only": False},
                "shell": {"default_cwd": str(root)},
                "skills": {"workspace": str(root), "home": str(home)},
            }.items():
                code = app if not index else app + "-" + project
                manifest = bundle / "apps" / app / "app.yaml"
                if index:
                    # Same binaries with distinct App IDs on one OIC.
                    copy = folder / code
                    shutil.copytree(manifest.parent, copy)
                    manifest = copy / "app.yaml"
                    manifest.write_text(manifest.read_text(encoding="utf-8").replace(
                        "code: " + app, "code: " + code, 1), encoding="utf-8")
                settings[code] = options
                labels[code] = {"project": project}
                manifests[code] = manifest
        write(config, {
            "version": 1, "state_dir": "./client-" + host,
            "host": {"id": host, "name": host}, "channel": {"id": "channel-" + host},
            "ois": {"url": origin, "credential_env": "OI_TEST_" + host.upper()},
            "app_config": settings, "workspace_roles": labels,
        })
        exe = bundle / ("oic" + suffix)
        launch(stack, exe, config, env, folder)
        ctl = [str(exe), "--config", str(config)]
        eventually(lambda: subprocess.run(ctl + ["status"], env=env, capture_output=True, timeout=4).returncode == 0)

        def load(*codes):
            for code in codes:
                proc = subprocess.run(ctl + ["load", str(manifests[code])], env=env, capture_output=True, timeout=35)
                assert proc.returncode == 0, (code, proc.stdout, proc.stderr)

        return load

    local = host_client("local", "alpha", "beta")
    local("filesystem", "shell")
    model = ThreadingHTTPServer(("127.0.0.1", 0), OiPeer)
    model.models, model.model_gate = [], None
    stack.callback(model.server_close)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    stack.callback(model.shutdown)
    routes = {"test": {"base_url": f"http://127.0.0.1:{model.server_port}", "model": "fixture"}}
    ra = stack.enter_context(Instance({
        "LOOM_OI_LOCAL_URL": origin, "LOOM_OI_LOCAL_INSTANCE_ID": marker["instance_id"],
        "LOOM_OI_LOCAL_WORKSPACE_TOKEN": env["OI_TEST_MANAGED"], "LOOM_OI_LOCAL_OWNER": "qa",
        "LOOM_MODEL_ROUTES": json.dumps(routes), "LOOM_DEFAULT_MODEL": "test",
    }))
    original = ra.api("POST", "agents", {"id": "primary"})

    def choices(expected):
        def ready():
            rows = ra.api("GET", "agents/primary/workspaces")
            if len(rows) == len(expected) and {p["workspace_ref"]: len(p["actions"]) for p in rows} == expected:
                return {p["workspace_ref"]: {"workspace_ref": p["workspace_ref"], "instance": p["instance"]}
                        for p in rows}

        result = eventually(ready, timeout=20)
        print("Automatically discovered", expected, flush=True)
        return result

    first = choices({"local.alpha": 9})
    local("skills")
    assert first == choices({"local.alpha": 11})
    local("filesystem-beta", "shell-beta", "skills-beta")
    remote = host_client("remote", "gamma")
    remote("filesystem", "shell", "skills")
    available = choices({"local.alpha": 11, "local.beta": 11, "remote.gamma": 11})
    assert original == ra.api("GET", "agents/primary")
    assert not any(t["source"] == "oi" for t in ra.api("GET", "agents/primary/tools"))
    sessions = {ref: ra.api("POST", "sessions", {"agent_id": "primary", "workspace": row})["id"]
                for ref, row in available.items()}

    def invoke(ref, action, args):
        host, project = ref.split(".")
        rid = ra.send(sessions[ref], "use " + json.dumps([host + "_" + action, args]))["run_id"]
        finished = ra.wait(rid)
        assert finished["status"] == "completed", (action, finished.get("error"))
        calls = ra.api("GET", f"runs/{rid}/tool-calls")
        assert len(calls) == 1 and calls[0]["status"] == "completed", (ref, action, calls)
        call = calls[0]
        assert call["oi_call_id"].startswith("call_")
        assert call["binding"]["service"] == "ra-workspace-" + host
        assert call["binding"]["source"]["action"] == action
        offered = {t["function"]["name"] for t in model.models[-1]["tools"]}
        assert {host + "_" + a for a in FILES + SHELL + SKILLS} <= offered
        print("Verified", project, action, flush=True)
        return call["result"]["structuredContent"]

    for ref in sessions:
        project = ref.split(".")[1]
        result = invoke(ref, "exec_command", {"cmd": f"echo from-{project} > result.txt"})
        assert result["exit_code"] == 0, result
    for ref in sessions:
        project = ref.split(".")[1]
        assert invoke(ref, "read_file", {"path": "result.txt"})["text"].strip() == "from-" + project
        assert (folder / project / "result.txt").read_text(encoding="utf-8").strip() == "from-" + project
        rows = invoke(ref, "list_skills", {})["items"]
        assert len(rows) == 1 and rows[0]["description"] == "Skill for " + project, rows
        skill = invoke(ref, "read_skill", {"ref": rows[0]["ref"]})
        assert "Instructions for " + project in json.dumps(skill)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="loom-managed-") as scratch, ExitStack() as stack:
        run(args.bundle.resolve(), Path(scratch), stack)
