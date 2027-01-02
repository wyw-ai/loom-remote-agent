"""Two RA API replicas, separate HOMEs and an isolated loopback PostgreSQL.

Requires psycopg and PostgreSQL binaries. The optional --old-bin must be a
pre-mode harness that already supports Session selections, e.g. c45228b.
No existing database, OIS, model credentials or workers are used.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
import hashlib
import os
from pathlib import Path
import secrets
import subprocess
from tempfile import TemporaryDirectory
from unittest.mock import patch

import psycopg
from psycopg import sql

from harness import Instance, free_port

EXT = ".exe" if os.name == "nt" else ""


@contextmanager
def postgres(pg, root):
    password = secrets.token_hex(24)
    port = free_port()
    options = dict(cwd=root, check=True, timeout=180, stdout=subprocess.DEVNULL,
                   creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    control = [pg / ("pg_ctl" + EXT), "-w", "-D", "data"]
    secret = root / "password"
    secret.write_text(password, encoding="ascii")
    try:
        subprocess.run([pg / ("initdb" + EXT), "-U", "postgres", "-A", "scram-sha-256",
                        "--pwfile=password", "--no-locale", "--no-sync", "-E", "UTF8",
                        "-D", "data"], **options)
    finally:
        secret.unlink()
    subprocess.run([*control, "-l", "server.log", "-o", f"-h 127.0.0.1 -p {port}",
                    "start"], **options)
    try:
        yield f"postgresql://postgres:{password}@127.0.0.1:{port}/postgres"
    finally:
        subprocess.run([*control, "-m", "fast", "stop"], **options)


@contextmanager
def replicas(binary, url, namespace, count=2):
    env = dict(LOOM_DATABASE_URL=url, LOOM_NAMESPACE=namespace, LOOM_ROLE="api")
    with patch.dict(os.environ, LOOM_TEST_BIN=str(binary)), ExitStack() as stack:
        apps = [stack.enter_context(Instance(env, start=False)) for _ in range(count)]
        with ThreadPoolExecutor(count) as pool:
            list(pool.map(Instance.start, apps))
        yield apps


def revisions(url, namespace):
    schema = "loom_" + hashlib.sha256(namespace.encode()).hexdigest()[:40]
    with psycopg.connect(url) as db:
        db.execute(sql.SQL("set search_path to {}").format(sql.Identifier(schema)))
        return db.execute("select agent,rev from agent_edits order by seq").fetchall()


def fresh_install(url, binary):
    with replicas(binary, url, "fresh") as apps:
        for api in apps:
            agents = api.api("GET", "agents")
            assert len(agents) == 1 and agents[0]["capability_mode"] == "full"
            tools = api.api("GET", "agents/assistant/tools")
            assert {t["id"] for t in tools if t["id"].startswith("remote_agent.")} == {
                "remote_agent." + action for action in
                ("inspect", "access", "preview", "apply", "dispatch", "control", "track")
            }
            assert api.api("GET", "agents/assistant")["effective_default_selection"] == []
        assert len(revisions(url, "fresh")) == 1
        normal = apps[0].api("POST", "agents", {"id": "writer"})
        assert normal["capability_mode"] == "standard"
        assert apps[1].api("GET", "agents/writer") == normal
    print("fresh install: one full assistant, seven actions, new Agent standard")


def upgrade(url, old, binary):
    with replicas(old, url, "upgrade", count=1) as (api,):
        a = api.api("POST", "agents", dict(id="assistant", name="Loom", system_prompt="keep"))
        b = api.api("POST", "agents", dict(id="other", allowed_selection=[], default_selection=[],
                    self_management=dict(enabled=True, fields=["description"])), token="admin-token")
        session = api.api("POST", "sessions", dict(agent_id="other", selection=[]))
    with replicas(binary, url, "upgrade") as apps:
        for api in apps:
            agents = api.api("GET", "agents")
            assert len(agents) == 2 and all(a["capability_mode"] == "custom" for a in agents)
            for previous in a, b:
                path = "agents/" + previous["id"]
                current = api.api("GET", path)
                for key in ("id", "owner", "name", "system_prompt", "instructions", "self_management",
                            "grants", "allowed_selection", "default_selection"):
                    assert previous.get(key) == current.get(key), key
                assert not any(t.get("toolset") == "loom.self" for t in current["tools"])
                bound = {t["id"] for t in api.api("GET", path + "/tools")}
                assert {"set_wakeup", "write_note", "remote_agent.access"} <= bound
            assert "selection" not in api.api("GET", "sessions/" + session["id"])
            # Reusing an older HOME must keep the official workspace plugin
            # recognized, or a Session can follow the Agent but lose its tools.
            packages = api.api("GET", "catalog/packages", token="admin-token")
            assert any(p["id"] == "workspace" and p["official"] for p in packages)
            api.api("GET", "workspace-managers", token="admin-token")
        after = revisions(url, "upgrade")
        assert len(after) == 4
    with replicas(binary, url, "upgrade", count=1):
        assert revisions(url, "upgrade") == after
    print("upgrade: owners, settings and Session preserved, no repeated migration")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pg-bin", type=Path, required=True)
    parser.add_argument("--bin", type=Path, required=True)
    parser.add_argument("--old-bin", type=Path)
    args = parser.parse_args()
    clean = {k: v for k, v in os.environ.items() if not k.upper().startswith(
        ("LOOM_", "OI_", "DEEPSEEK_", "PG"))}
    with patch.dict(os.environ, clean, clear=True), TemporaryDirectory(prefix="ra-modes-") as root:
        with postgres(args.pg_bin.resolve(), Path(root)) as url:
            fresh_install(url, args.bin.resolve())
            if args.old_bin:
                upgrade(url, args.old_bin.resolve(), args.bin.resolve())
