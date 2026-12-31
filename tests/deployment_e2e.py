"""Exercise real native deployment and shared DB/Redis across restarts.
Only model output is synthetic. Set LOOM_REDIS_URL and optionally LOOM_DATABASE_URL.
"""

import argparse
import hashlib
import json
import os
import re
import sys
import tempfile
import threading
import uuid
from contextlib import ExitStack
from http.server import ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from acceptance_internal_tools import OiPeer
from harness import free_port
from compose_smoke import SERVER_ACTIONS
from oi_workspace_e2e import eventually

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import deploy


def scenario(bundle, root):
    model = ThreadingHTTPServer(("127.0.0.1", 0), OiPeer)
    model.models, model.model_gate = [], None
    threading.Thread(target=model.serve_forever, daemon=True).start()
    source = f"http://127.0.0.1:{model.server_port}"
    os.environ["LOOM_MODEL_ROUTES"] = json.dumps(
        {"fixture": {"model": "test", "base_url": source}}
    )
    release = {
        "package": "proof-tools",
        "version": "1",
        "code": "return function(loom) end",
    }
    digest = hashlib.sha256(
        json.dumps(release, sort_keys=True, separators=(",", ":")).encode()
    ).hexdigest()
    policy = root / "management.json"
    policy.write_text(
        json.dumps(
            {
                "caller_agents": ["manager"],
                "agents": ["research", "assistant"],
                "actions": ["inspect", "access", "preview", "apply", "dispatch", "control", "track"],
                "operations": [
                    "agent.list", "agent.read", "agent.update", "agent.create",
                    "session.list", "run.list", "run.events", "run.read",
                    "runtime.plugin", "runtime.install_plugin", "runtime.update_plugin",
                ],
                "packages": ["proof-tools"],
                "plugins": ["proof-tools"],
                "source_digests": {"proof-tools": {"1": digest}},
                "fields": ["description", "enabled"],
                "allow_created_agents": True,
                "read_fields": ["description"],
                "delegate": {
                    "self_management": {"enabled": True, "fields": ["description"]}
                },
            }
        )
    )
    args = argparse.Namespace(
        state=root,
        workspace=root / "projects",
        bundle=bundle,
        bind="127.0.0.1:" + str(free_port()),
        ois_port=free_port(),
        role="native",
        reuse_oi=False,
        ra_management=policy,
    )
    base = "http://" + args.bind + "/api/"

    def api(path, body=None, method=None):
        admin = (root / "ra/admin-token").read_text()
        req = Request(
            base + path,
            method=method,
            data=json.dumps(body).encode() if body is not None else None,
            headers={
                "Content-Type": "application/json",
                "Authorization": "Bearer " + admin,
                "Idempotency-Key": uuid.uuid4().hex,
            },
        )
        try:
            with urlopen(req, timeout=45) as response:
                return json.load(response)
        except HTTPError as exc:
            raise AssertionError((path, exc.code, exc.read()[:256])) from exc

    def run_calls(session, action, args):
        event = api("events", {"content": "use " + json.dumps([action, args])})
        run_id = api(
            "events/" + event["id"] + "/deliveries",
            {"target": {"session_id": session}, "action": "start_run"},
        )["run_id"]

        def terminal():
            run = api("runs/" + run_id)
            return (
                run if run["status"] in ("failed", "completed", "cancelled") else None
            )

        outcome = eventually(terminal, timeout=65)
        calls = api("runs/" + run_id + "/tool-calls")
        assert outcome["status"] == "completed", outcome.get("error")
        return calls

    def invoke(session, action, args):
        calls = run_calls(session, action, args)
        assert all(c["status"] == "completed" for c in calls), [
            (c["tool_id"], c.get("error")) for c in calls
        ]
        assert calls[-1]["external_dispatch"]["transport"] == "core"
        return calls[-1]["result"]["structuredContent"]

    def replica(stack):
        # Independent process and HOME, same deployment, peer and backend.
        if not os.getenv("LOOM_DATABASE_URL"):
            return base
        state = root / "ra"
        env = {**os.environ, **json.loads((state / "env.json").read_text())}
        env["LOOM_HOME"] = str(root / "replica-home")
        env["OI_LINK_REDIS"] = os.getenv("LOOM_PEER_REDIS_URL", env["LOOM_REDIS_URL"])
        bind = "127.0.0.1:" + str(free_port())
        deploy.client(stack, state, bundle, env, bind, False)
        return "http://" + bind + "/api/"

    def management(peer, project_sid):
        def visible():
            catalog = api("agents/assistant/capabilities?all=true")
            return next((r for r in catalog if r["app"] == "remote-agent" and r["ready"]), None)

        remote = eventually(visible)
        assert sorted(r["name"] for r in remote["actions"]) == sorted(json.loads(policy.read_text())["actions"])
        api("agents", {"id": "research", "name": "Research", "description": "before"})
        revision = api("agents/research")["revision"]

        def manager(aid):
            choice = [{"ref": remote["ref"]}]
            api("agents", {"id": aid, "allowed_selection": choice, "default_selection": []})
            return api("sessions", {"agent_id": aid, "selection": choice})["id"]

        sid = manager("manager")

        def check_replica(path):
            return deploy.api(peer, path, (root / "ra/admin-token").read_text())

        model.search_only = True
        found = run_calls(sid, "search_tools", {"query": "oi_remote_agent_inspect"})
        assert "oi_remote_agent_inspect" in str(found[0]["result"]), found[0].get("error")

        def call(session, action, body):
            # The outer target selects an OIS instance. A remote action's
            # target selects an Agent/session and lives in its arguments.
            if action in ("inspect", "access", "preview", "dispatch", "control"):
                body = "arguments={" + body + "}"
            code = f"return tools.call('oi_remote_agent_{action}', {{{body}}})"
            calls = run_calls(session, "code_exec", {"code": code})
            assert calls[0]["external_dispatch"]["transport"] == "core"
            return calls

        def apply(body):
            preview = call(sid, "preview", body)
            ref = re.search(r"plan_[0-9a-f-]+", str(preview[0].get("result")))
            assert ref, [(c["tool_id"], c.get("error"), str(c.get("result"))[:260]) for c in preview]
            return call(sid, "apply", f"plan_ref='{ref.group()}'")

        calls = call(sid, "inspect", "resource='agent',target='research'")
        assert "Research" not in str(calls[0].get("result"))
        assert "before" in str(calls[0].get("result")) and revision in str(
            calls[0]["result"]
        ), [(c["tool_id"], c.get("error"), str(c.get("result"))[:260]) for c in calls]
        edit = "resource='agent',operation='update',target='research',desired={description='after'}"
        for who, body in ((manager("unauthorized"), edit), (sid, edit.replace("description", "name"))):
            assert "plan_ref" not in str(call(who, "preview", body)[0].get("result"))
        assert api("agents/research")["revision"] == revision
        calls = apply(edit)
        research = api("agents/research")
        assert (
            research["description"] == "after" and research["revision"] != revision
        ), [(c["tool_id"], c.get("error"), str(c.get("result"))[:260]) for c in calls]
        created = apply("resource='agent',operation='create',desired={name='Fresh',description='Assigned'}")
        fresh = next((a for a in api("agents") if a["name"] == "Fresh"), None)
        assert fresh and fresh["id"] in str(created[0]["result"]), [
            (c["tool_id"], c.get("error")) for c in created
        ]
        assert api("agents/" + fresh["id"])["self_management"] == {
            "enabled": True,
            "fields": ["description"],
        }
        read = call(sid, "inspect", f"resource='agent',target='{fresh['id']}'")
        assert "Assigned" in str(read[0]["result"])
        assert check_replica("agents/research")["revision"] == research["revision"]
        assert check_replica("agents/" + fresh["id"])["name"] == "Fresh"
        rid = next(
            r["id"] for r in check_replica("runs") if r["session_id"] == project_sid
        )
        for action, selection, expected in (
            ("inspect", "resource='session',view='list',target='assistant'", project_sid),
            ("track", f"session_id='{project_sid}'", rid),
            ("track", f"view='events',run_id='{rid}'", rid),
            ("track", f"run_id='{rid}'", project_sid),
        ):
            calls = call(sid, action, selection)
            assert expected in str(calls[0].get("result")), [
                (c["tool_id"], c.get("error"), str(c.get("result"))[:260])
                for c in calls
            ]
        # Only the pinned source may be installed. A separate, revisioned
        # update is needed to enable the new instance.
        source_table = ",".join(f"{k}={v!r}" for k, v in release.items())
        install = (
            "resource='runtime',operation='install_plugin',desired={package='proof-tools',version='1',source={"
            + source_table
            + "}}"
        )
        refused = call(sid, "preview", install.replace("function(loom)", "function(other)"))
        assert "plan_ref" not in str(refused[0].get("result"))
        assert not any(p["id"] == "proof-tools" for p in check_replica("plugins"))
        result = apply(install)
        assert "proof-tools" in str(result[0].get("result")), [
            (c["tool_id"], c.get("error")) for c in result
        ]
        plugin = check_replica("plugins/proof-tools")
        assert plugin["enabled"] is False
        result = apply("resource='runtime',operation='update_plugin',target='proof-tools',desired={enabled=true}")
        assert check_replica("plugins/proof-tools")["enabled"] is True, [
            (c["tool_id"], c.get("error"), str(c.get("result"))[:180]) for c in result
        ]
        if peer != base:
            print(
                "Agent changes and Session/Run/Event reads verified with two server processes on PostgreSQL",
                flush=True,
            )
        print(
            "Scoped Remote Agent instance discovery, Code Mode call and caller/field restrictions verified",
            flush=True,
        )

    def reuse_oi():
        current = json.loads((root / "ra/env.json").read_text())
        instance = (root / "ra/ois-id").read_text()
        old_config = (root / "ois/ois.yaml").read_bytes()
        other = root / "reuse"
        overrides = {
            k: current[k]
            for k in ("LOOM_OI_LOCAL_URL", "LOOM_OI_LOCAL_WORKSPACE_TOKEN")
        }
        overrides.update(LOOM_OI_LOCAL_INSTANCE_ID=instance)
        secondary = argparse.Namespace(**vars(args))
        secondary.state = other
        secondary.bind = "127.0.0.1:" + str(free_port())
        secondary.reuse_oi = True
        secondary.ra_management = None
        with patch.dict(os.environ, overrides), ExitStack() as reuse:
            # Isolated RA should use its own SQLite event queue when its
            # operator supplies only the external OIS pairing.
            for key in (
                "LOOM_DATABASE_URL",
                "LOOM_REDIS_URL",
                "LOOM_REDIS_STREAM",
                "LOOM_EVENT_BUS",
            ):
                os.environ.pop(key, None)
            running = deploy.launch(secondary, reuse)
            assert (
                deploy.api("http://" + secondary.bind, "/health")["event_bus"]
                == "local"
            )
            assert (
                len(running) == 1
                and not (other / "oic").exists()
                and not (other / "ois").exists()
            )
            assert (other / "ra/ois-id").read_text() == instance
            assert (root / "ois/ois.yaml").read_bytes() == old_config
            token = (other / "ra/admin-token").read_text()
            directory = eventually(
                lambda: deploy.api(
                    "http://" + secondary.bind,
                    "/api/agents/assistant/workspaces",
                    token,
                )
            )
            assert directory[0]["alias"] == "local"
            print(
                "Reused an existing OIS without provisioning or modifying it.",
                flush=True,
            )

    def choices(n):
        def ready():
            rows = api("agents/assistant/workspaces")
            if len(rows) == n and all(set(p["actions"]) == SERVER_ACTIONS for p in rows):
                return {
                    p["alias"]: {k: p[k] for k in ("ref", "workspace_ref")}
                    for p in rows
                }

        return eventually(ready)

    try:
        with ExitStack() as stack:
            deploy.launch(args, stack)
            first = choices(1)
            reuse_oi()
            revision = api("agents/assistant")["revision"]
            (manager,) = api("workspace-managers")
            prefix = (
                "workspace-managers/"
                + manager["instance"]
                + "/"
                + manager["instance_ref"]
                + "/"
            )
            api(
                prefix + "create_workspace",
                {
                    "name": "two",
                    "alias": "two",
                    "environment": "projects",
                    "apps": ["filesystem", "shell", "skills"],
                    "directory": "two",
                },
            )
            projects = choices(2)
            targets = {p["alias"]: p["target"] for p in api("agents/assistant/workspaces")}
            assert (
                first["local"] == projects["local"]
                and first["local"] != projects["two"]
            )
            parallel = api(
                "sessions",
                {"agent_id": "assistant", "selection": [{"ref": p["ref"]} for p in projects.values()]},
            )
            assert len(parallel["selection"]) == 2
            for name, project in projects.items():
                single = api(
                    "sessions", {"agent_id": "assistant", "selection": [{"ref": project["ref"]}]}
                )
                cmd = (
                    f"[IO.File]::WriteAllText((Join-Path $PWD 'proof.txt'), '{name}')"
                    if os.name == "nt"
                    else f"printf '{name}' > proof.txt"
                )
                result = invoke(single["id"], "exec_command", {"cmd": cmd})
                assert result["exit_code"] == 0, result
            for name in reversed(projects):
                assert (
                    invoke(parallel["id"], "read_file", {"target": targets[name], "path": "proof.txt"})[
                        "text"
                    ]
                    == name
                )
                assert invoke(parallel["id"], "list_skills", {"target": targets[name]}) is not None
            print(
                "Two independently writable projects; shared session, filesystem and skills verified",
                flush=True,
            )
            api(
                prefix + "stop_workspace",
                {"workspace_id": projects["two"]["workspace_ref"]},
            )
            assert choices(1) == first
            selected = api(
                "agents/assistant/tools/preview", {"session_id": parallel["id"]}
            )
            assert not any(t.get("target") == targets["two"] for t in selected)
            assert (
                invoke(parallel["id"], "read_file", {"target": targets["local"], "path": "proof.txt"})["text"]
                == "local"
            )
            previous = (root / "ra/ois-id").read_text()
        with ExitStack() as stack:
            deploy.launch(args, stack)
            assert previous == (root / "ra/ois-id").read_text()
            assert choices(1) == first
            assert len(api("agents")) == 1
            assert api("agents/assistant")["revision"] == revision
            api(
                prefix + "start_workspace",
                {"workspace_id": projects["two"]["workspace_ref"]},
            )
            assert choices(2) == projects
            assert (
                invoke(parallel["id"], "read_file", {"target": targets["two"], "path": "proof.txt"})["text"]
                == "two"
            )
            print(
                "Withdrawal and restart preserved project IDs, choices and files",
                flush=True,
            )
            management(replica(stack), parallel["id"])
    finally:
        model.shutdown()
        model.server_close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--temp", type=Path)
    a = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="ra", dir=a.temp) as state:
        scenario(a.bundle.resolve(), Path(state).resolve())
