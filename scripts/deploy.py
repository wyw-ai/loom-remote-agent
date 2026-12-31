"""Start a native RA distribution or initialize a role in Docker Compose.
Uses only the Python standard library. Credentials are created once and never
printed. Existing external services are not provisioned or stopped.
"""

import argparse
import hashlib
import json
import os
import re
import secrets
import signal
import ssl
import subprocess
import sys
import time
from contextlib import ExitStack
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, HTTPSHandler, Request, build_opener

EXT = ".exe" if os.name == "nt" else ""
OIS_PORT = 25220
EXECUTE = {"channel": "server", "app": "code-mode", "action": "execute"}


def provision(file, value):
    """Publish complete files, including on restart after partial initialization."""
    file.parent.mkdir(mode=0o700, exist_ok=True, parents=True)
    if file.is_symlink():
        raise RuntimeError(f"unexpected symlink {file}")
    if not file.exists():
        tmp = file.with_name(file.name + "." + secrets.token_hex(4))
        tmp.write_text(value, encoding="utf-8")
        tmp.chmod(0o600)
        try:
            os.link(tmp, file)
        except FileExistsError:
            pass
        finally:
            tmp.unlink()
    return file.read_text(encoding="utf-8").strip()


def secret(root, name):
    return provision(root / name, secrets.token_hex(32))


def bind_event_sources(root, env):
    """Opt in named event producers without delegating the management identity."""
    names = env.get("LOOM_EVENT_SOURCES", "").strip()
    sources = [s.strip() for s in names.split(",")] if names else []
    if len(set(sources)) != len(sources) or any(
        not re.fullmatch(r"[a-z][a-z0-9_-]{0,62}", s) or s in {"user", "loom", "chat"}
        for s in sources
    ):
        raise ValueError("LOOM_EVENT_SOURCES requires distinct external source IDs")
    # Validate speaker identities before provisioning anything. No tools or
    # approval phrases belong in this list, and the producer remains source-only.
    authorities = json.loads(env.get("LOOM_ACCESS_AUTHORITY_JSON") or "[]")
    if not isinstance(authorities, list) or any(
        not isinstance(a, dict)
        or a.keys() != {"owner", "source", "conversation", "sender"}
        or any(not isinstance(v, str) or v.strip() in {"", "*"} for v in a.values())
        or a["owner"] != env.get("LOOM_OI_LOCAL_OWNER")
        or a["source"] not in sources
        for a in authorities
    ):
        raise ValueError("LOOM_ACCESS_AUTHORITY_JSON requires exact local speaker identities on named event sources")
    if not sources:
        return
    identities = json.loads(env["LOOM_AUTH_JSON"])
    owner = env["LOOM_OI_LOCAL_OWNER"]
    prefix = "Authorization: Bearer "
    for source in sources:
        line = provision(root / ("source-" + source + ".header"),
                         prefix + secrets.token_hex(32))
        token = line.removeprefix(prefix)
        if not line.startswith(prefix) or not re.fullmatch("[a-f0-9]{64}", token) or token in identities:
            raise ValueError("invalid or duplicate named event source credential")
        identities[token] = {"owner": owner, "source": True, "source_id": source}
    env["LOOM_AUTH_JSON"] = json.dumps(identities)


def config(root, name, data):
    return json.loads(provision(root / name, json.dumps(data, indent=2)))


# These are RA application actions, never OIS-reserved names.
MANAGEMENT_ACTIONS = frozenset({"inspect", "access", "preview", "apply", "dispatch", "track", "control"})
MANAGEMENT_OPERATIONS = frozenset({
    "agent.list", "agent.read", "agent.history", "agent.create", "agent.update",
    "agent.delete", "agent.restore", "agent.dispatch", "session.list", "session.read",
    "session.create", "session.update", "session.dispatch", "run.list", "run.read",
    "run.events", "run.control", "capability.acquire", "capability.apps", "capability.models",
    "capability.tools", "capability.toolsets", "capability.workspaces", "runtime.docs",
    "runtime.plugins", "runtime.plugin", "runtime.install_plugin", "runtime.update_plugin",
    "runtime.refresh",
})


def management_policy(value):
    """No defaults that authorize a caller or a target implicitly."""
    lists = {
        "caller_agents",
        "actions",
        "operations",
        "preview_only",
        "agents",
        "fields",
        "read_fields",
        "plugins",
        "packages",
        "models",
    }
    if not isinstance(value, dict) or value.keys() - lists - {
        "allow_created_agents",
        "source_digests",
        "delegate",
    }:
        raise ValueError("Expected an RA management policy with supported fields only")
    if not isinstance(value.get("allow_created_agents", False), bool):
        raise TypeError("allow_created_agents must be boolean")
    for field in lists:
        items = value.get(field, [])
        if (
            not isinstance(items, list)
            or not all(
                isinstance(v, str) and re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.:/-]*", v)
                for v in items
            )
            or len(set(items)) != len(items)
        ):
            raise ValueError(f"Invalid RA management scope: {field}")
    if not value.get("caller_agents") or not value.get("actions"):
        raise ValueError("RA management requires explicit caller_agents and actions")
    if set(value["actions"]) - MANAGEMENT_ACTIONS:
        raise ValueError("Unknown remote-agent action")
    actions = set(value["actions"])
    operations = set(value.get("operations", MANAGEMENT_OPERATIONS))
    if not operations or operations - MANAGEMENT_OPERATIONS:
        raise ValueError("Expected known remote-agent operations")
    if set(value.get("preview_only", ())) - operations:
        raise ValueError("Only delegated operations can be made preview-only")
    if "apply" in actions and "preview" not in actions:
        raise ValueError("Apply requires preview for the same binding")
    if "delegate" in value:
        delegation = value["delegate"]
        if (
            "apply" not in actions or "agent.create" not in operations
            or not isinstance(delegation, dict)
            or delegation.keys() - {"grants", "allowed_selection", "self_management"}
        ):
            raise ValueError("Only agent.create can delegate approved scopes")
    pins = value.get("source_digests", {})
    if not isinstance(pins, dict) or (
        pins and ("apply" not in actions or "runtime.install_plugin" not in operations)
    ):
        raise ValueError("Package pins require runtime.install_plugin")
    for package, versions in pins.items():
        if (
            package not in value.get("packages", [])
            or not isinstance(versions, dict)
            or not versions
        ):
            raise ValueError("Expected an authorized package and pinned versions")
        if not all(
            version
            and isinstance(digest, str)
            and re.fullmatch(r"[a-f0-9]{64}", digest)
            for version, digest in versions.items()
        ):
            raise ValueError("Expected a SHA-256 source digest per version")
    return value


def validate_exports(exports):
    if not isinstance(exports, dict) or exports.keys() != {"management"}:
        raise ValueError("Invalid ra/exports.json. Migrate older policies with scripts/migrate_management.py")
    if exports["management"] is not None:
        management_policy(exports["management"])


def exports_for(ra, ois, management):
    initialized = (ra / "env.json").exists() or (ra / "initialized").exists()
    published = (ois / "ois.yaml").exists()
    if (initialized or published) and not (ra / "exports.json").exists():
        raise ValueError(
            "Missing ra/exports.json for an existing deployment. Restore the matching "
            "publication policy and OIS configuration or use a new state directory."
        )
    if initialized and not published:
        raise ValueError(
            "Missing ois/ois.yaml for an existing deployment. Restore the matching OIS configuration."
        )
    requested = {"management": management}
    validate_exports(requested)
    saved = config(ra, "exports.json", requested)
    validate_exports(saved)
    if management is not None and saved["management"] != management:
        raise ValueError(
            "RA publication policy differs from saved exports; review existing RA and OIS grants before changing them"
        )
    return saved


def local_ref(channel, app):
    """The combined distribution pins Host=channel and package=instance.

    Bootstrap only: SDK callbacks must be scoped before the first registration.
    Consumers always select refs from the authorized directory.
    """
    parts = json.dumps([channel, channel, app, app], separators=(",", ":"))
    return "inst-" + hashlib.sha256(parts.encode()).hexdigest()[:30]


def endpoint(realm, origin, owner, exports):
    validate_exports(exports)
    entries = []
    if exports["management"] is not None:
        policy = exports["management"].copy()
        names = policy.pop("actions")
        pins = policy.pop("source_digests", {})
        delegate = policy.pop("delegate", None)
        entries.extend(
            {
                "instance_ref": local_ref("ra-main", "remote-agent"),
                "action": name,
                "expected_source": {
                    "channel": "ra-main",
                    "app": "remote-agent",
                    "action": name,
                },
                "principal": "consumer:" + local_ref("ra-main", "remote-agent") + ":OI_ACCESS",
                "owner": owner,
                "caller_peer": "ra-main",
                **policy,
                **({"source_digests": pins} if name in {"preview", "apply"} else {}),
                **(
                    {"delegate": delegate}
                    if name in {"preview", "apply"} and delegate
                    else {}
                ),
            }
            for name in names
        )

    return {
        "realm": realm,
        "endpoint": "ois-main",
        "peer": "ra-main",
        "key_env": "OI_LINK_KEY",
        "redis_url_env": "OI_LINK_REDIS",
        "consumer_token_env": "OI_ACCESS",
        "origin": origin,
        "executor": {
            "instance_ref": local_ref("server", "code-mode"),
            "action": "execute",
            "expected_source": EXECUTE,
        },
        "entries": entries,
    }


def server_config(root, realm, url, tls, pg, exports):
    validate_exports(exports)

    def grant(channel, app, actions, credential="OI_ACCESS"):
        return {
            "channel": channel, "app": app, "actions": list(actions),
            "access": {"credential_env": credential},
        }

    grants = [grant("server", "code-mode", ["execute"])]
    if policy := exports["management"]:
        grants.append(grant("ra-main", "remote-agent", policy["actions"]))
    server = {
        "listen": ("0.0.0.0" if tls else "127.0.0.1") + ":" + str(urlsplit(url).port),
        "public_url": url,
        "data_file": str(root / "catalog.json"),
        "request_timeout_ms": 90000,
    }
    if tls:
        server.update(
            tls_cert=str(root / "server.pem"), tls_key=str(root / "server.key")
        )
    return {
        "version": 1,
        "state_dir": str(root / "state"),
        "server": server,
        "admin": {"token_env": "OI_ADMIN"},
        "device_invites": {
            "issuer_env": "OI_JOIN",
            "consumer_env": "OI_ACCESS",
            "managed_app": "workspace-manager",
            "capability": "loom.workspace.v1",
        },
        "core": {
            "realm": realm,
            "endpoint": "ois-main",
            "redis_url_env": "OI_REDIS",
            **({"database_env": "OI_DATABASE"} if pg else {}),
            "peers": {
                "ra-main": {
                    "key_env": "OI_LINK_KEY",
                    "consumer_token_env": "OI_ACCESS",
                    **(
                        {"forward_caller": True}
                        if exports["management"]
                        else {"redis_url_env": "OI_LINK_REDIS"}
                    ),
                    "channel": "ra-main",
                }
            },
        },
        "channels": {
            "server": {
                "expected_host_id": "server",
                "credential_env": "OI_CHANNEL",
                "delegate_actions": ["code-mode.execute"],
                "managed_apps": ["workspace-manager"],
                "project_credential_env": "OI_ACCESS",
                "management_credential_env": "OI_ACCESS",
            },
            "ra-main": {"expected_host_id": "ra-main", "credential_env": "OI_REVERSE"},
        },
        "instance_grants": grants,
    }


def initialize(
    state, workspace, url, *, compose=False, reuse=False, management=None,
    connection=None,
):
    ra, oic, ois = (state / k for k in ("ra", "oic", "ois"))
    oi = connection or os.environ
    mode = {
        "reuse": reuse,
        "compose": compose,
        "owner": oi.get("LOOM_OI_LOCAL_OWNER", "local"),
        "origin": oi.get("LOOM_OI_LOCAL_URL", "").rstrip("/") if reuse else url,
        "workspace": None if reuse else str(workspace),
        "storage": "postgres"
        if os.getenv("LOOM_DATABASE_URL") or (compose and not reuse)
        else "sqlite",
    }
    if connection:
        mode["standard_oi"] = connection["LOOM_OI_LOCAL_INSTANCE_ID"]
    if config(ra, "profile.json", mode) != mode:
        raise RuntimeError(
            "Deployment profile changed. Restore the original parameters or choose a new state directory."
        )
    namespace = provision(ra / "namespace", "loom-" + secrets.token_hex(7))
    token = secret(ra, "admin-token")
    owner = mode["owner"]
    ra_env = {
        "LOOM_NAMESPACE": namespace,
        "LOOM_HOME": str(ra / "home"),
        "LOOM_OI_LOCAL_OWNER": owner,
        "LOOM_AUTH_JSON": json.dumps(
            {token: {"owner": owner, "admin": True, "approve": True}}
        ),
    }
    if reuse:
        # The external OIS remains authoritative for identity, authorization and
        # native credentials. No OIS/OIC state is created on this branch.
        config(ra, "env.json", ra_env)
        return
    exports = exports_for(ra, ois, management)
    ra_env["LOOM_REDIS_STREAM"] = f"loom:{namespace}:events"
    key = secret(ois, "peer-key")
    consumer = secret(ois, "consumer-token")
    channel = secret(ois, "channel-token")
    ois_env = {
        "OI_ADMIN": secret(ois, "admin-token"),
        "OI_JOIN": secret(ois, "device-issuer-token"),
        "OI_ACCESS": consumer,
        "OI_CHANNEL": channel,
        "OI_REVERSE": secret(ois, "reverse-token"),
        "OI_LINK_KEY": key,
    }
    oic_env = {"OI_CHANNEL": channel}
    ra_env.update(
        LOOM_OI_LOCAL_URL=url,
        LOOM_OI_LOCAL_WORKSPACE_TOKEN=consumer,
        LOOM_OI_DEVICE_ISSUER=ois_env["OI_JOIN"],
        OI_LINK_KEY=key,
        OI_ACCESS=consumer,
    )
    client = {"url": url, "credential_env": "OI_CHANNEL"}
    if compose:
        init_databases(state, namespace, ra_env, ois_env)
        tls(ois, ra, oic)
        client["ca_file"] = str(oic / "ca.pem")
        ra_env["LOOM_OI_CA_FILE"] = str(ra / "ca.pem")
    pg = compose or bool(os.getenv("LOOM_DATABASE_URL"))
    expected = server_config(ois, namespace, url, compose, pg, exports)
    actual = config(ois, "ois.yaml", expected)
    if (
        actual.get("instance_grants") != expected["instance_grants"]
        or actual.get("core", {}).get("peers", {}).get("ra-main")
        != expected["core"]["peers"]["ra-main"]
    ):
        raise ValueError(
            "RA publication policy in ra/exports.json does not match ois/ois.yaml"
        )
    config(
        oic,
        "oic.yaml",
        {
            "version": 1,
            "host": {"id": "server", "name": "server"},
            "state_dir": str(oic / "state"),
            "channel": {"id": "server"},
            "ois": client,
        },
    )
    provision(oic / "workspace", str(workspace))
    for folder, env in ((ra, ra_env), (oic, oic_env), (ois, ois_env)):
        config(folder, "env.json", env)


def init_databases(state, realm, ra, ois):
    pg, redis = state / "db", state / "redis"
    secret(pg, "password")
    (pg / "password").chmod(0o644)
    sql = []
    for role, target, variable in (
        ("loom_ra", ra, "LOOM_DATABASE_URL"),
        ("loom_ois", ois, "OI_DATABASE"),
    ):
        password = secret(pg, role)
        sql.extend(
            (
                f"CREATE ROLE {role} LOGIN PASSWORD '{password}';",
                f"CREATE DATABASE {role} OWNER {role};",
                f"REVOKE CONNECT ON DATABASE {role} FROM PUBLIC;",
            )
        )
        target[variable] = (
            f"postgresql://{role}:{password}@db:5432/{role}?sslmode=disable"
        )
    provision(pg / "create.sql", "\n".join(sql) + "\n")
    # Only the database entrypoint receives this volume. It runs as postgres.
    (pg / "create.sql").chmod(0o644)
    inbound = f"~loom:{realm}:ra-main:ois-main:v1 ~loom:{realm}:ois-main:ra-main:v1"
    acl = ["user default off"]
    for user, scope in (
        ("ra", "~" + ra["LOOM_REDIS_STREAM"]),
        ("peer", inbound),
        ("ois", inbound),
    ):
        password = secret(redis, user)
        acl.append(
            f"user {user} on >{password} {scope} +ping +xadd +xreadgroup +xgroup|create +xack +xautoclaim"
        )
        url = f"redis://{user}:{password}@redis:6379/0"
        if user == "ra":
            ra["LOOM_REDIS_URL"] = url
        if user == "ois":
            ois["OI_REDIS"] = url
        if user == "peer":
            ra["OI_LINK_REDIS"] = ois["OI_LINK_REDIS"] = url
    provision(redis / "users.acl", "\n".join(acl) + "\n")
    (redis / "users.acl").chmod(0o644)


def tls(ois, ra, oic):
    def openssl(*args):
        subprocess.run(
            ["openssl", *args],
            cwd=ois,
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )

    if not (ois / "server.pem").exists():
        openssl(
            "req",
            "-x509",
            "-newkey",
            "rsa:3072",
            "-nodes",
            "-days",
            "3650",
            "-subj",
            "/CN=Loom local CA",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
            "-addext",
            "subjectKeyIdentifier=hash",
        )
        openssl(
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=ois",
            "-keyout",
            "server.key",
            "-out",
            "server.csr",
        )
        provision(
            ois / "server.ext",
            "subjectAltName=DNS:ois,DNS:localhost,IP:127.0.0.1\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid:always\nsubjectKeyIdentifier=hash",
        )
        openssl(
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            "server.pem",
            "-days",
            "825",
            "-extfile",
            "server.ext",
        )
        (ois / "ca.key").unlink()
    for root in (ra, oic):
        provision(root / "ca.pem", (ois / "ca.pem").read_text())


def wait(check, label, timeout=60):
    deadline = time.monotonic() + timeout
    last_error = None
    while True:
        try:
            result = check()
            if result:
                return result
        except HTTPError as e:
            if e.code < 500:
                raise RuntimeError(f"{label} HTTP {e.code}") from e
            last_error = e
        except (OSError, URLError) as e:
            last_error = e
        if time.monotonic() > deadline:
            detail = f" ({last_error})" if last_error else ""
            raise RuntimeError(f"Timed out waiting for {label}{detail}") from last_error
        time.sleep(0.25)


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        # The deployment identity was approved for this exact endpoint.
        return None


def api(base, path, token=None, data=None, ca=None, expected=None):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    if expected:
        headers["Loom-Expected-Instance"] = expected
    context = ssl.create_default_context(cafile=ca) if ca else None
    request = Request(
        base + path,
        headers=headers,
        data=json.dumps(data).encode() if data is not None else None,
    )
    opener = build_opener(NoRedirect(), HTTPSHandler(context=context))
    with opener.open(request, timeout=8) as res:
        return json.load(res)


def start(stack, cmd, env):
    proc = subprocess.Popen([str(x) for x in cmd], env=env)

    def stop():
        if proc.poll() is not None:
            return
        if "--foreground" in cmd:
            try:
                subprocess.run(
                    [*cmd[:3], "stop"],
                    check=False,
                    env=env,
                    timeout=20,
                    stdout=subprocess.DEVNULL,
                )
            except subprocess.TimeoutExpired:
                pass
        if proc.poll() is None:
            proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()

    stack.callback(stop)
    return proc


def host(stack, root, bundle, env):
    binary = bundle / ("oic" + EXT)
    args = [str(binary), "--config", str(root / "oic.yaml")]

    def cli(*opts):
        return subprocess.run(
            [*args, *opts], env=env, stdout=subprocess.PIPE, check=True, timeout=180
        )

    proc = start(stack, [*args, "start", "--foreground"], env)

    def ready():
        if proc.poll() is not None:
            raise RuntimeError("OIC failed to start")
        # OIC also exits successfully when reporting {"running":false}
        # during startup. Wait for the control endpoint before installing.
        status = subprocess.run(
            [*args, "status"], check=False, timeout=10, env=env, capture_output=True
        )
        return status.returncode == 0 and json.loads(status.stdout).get("running") is True

    wait(ready, "OIC")
    workspace = Path((root / "workspace").read_text(encoding="utf8"))
    if not (root / "executor.ready").exists():
        cli("install", str(bundle / "code-mode/app.yaml"))
        cli("run", "code-mode", "--set", "state_dir=" + str(root / "programs"))
        provision(root / "executor.ready", "1")
    if not (root / "workspace.ready").exists():
        workspace.mkdir(parents=True, exist_ok=True)
        cli(
            "install",
            str(bundle / "workspace-bundle/bundle.yaml"),
            "--set",
            "root=" + str(workspace),
            "--set",
            "name=local",
            "--set",
            "apps=filesystem,shell,skills",
        )
        provision(root / "workspace.ready", "1")
    return proc


def client(stack, root, bundle, env, bind, reuse, verified=False):
    url = env["LOOM_OI_LOCAL_URL"].rstrip("/")
    ca = env.get("LOOM_OI_CA_FILE")
    parsed = urlsplit(url)
    if (
        not parsed.hostname
        or parsed.username is not None
        or parsed.query
        or parsed.fragment
    ):
        raise RuntimeError("Invalid OIS address")
    if not (
        parsed.scheme == "https"
        or (
            parsed.scheme == "http"
            and parsed.hostname in ("127.0.0.1", "::1", "localhost")
        )
    ):
        raise RuntimeError("Use HTTPS or a loopback OIS origin")
    marker = wait(lambda: api(url, "/.well-known/loom-oi", ca=ca), "OIS")
    if marker.get("protocol") != "loom-oi-connect.v1":
        raise RuntimeError("Unsupported OIS")
    identity = marker["instance_id"]
    if (reuse and env["LOOM_OI_LOCAL_INSTANCE_ID"] != identity) or provision(
        root / "ois-id", identity
    ) != identity:
        raise RuntimeError("OIS identity changed; verify the paired deployment")
    env.update(LOOM_OI_LOCAL_INSTANCE_ID=identity, LOOM_BIND=bind)
    if not reuse:
        exports = json.loads((root / "exports.json").read_text(encoding="utf8"))
        peer = endpoint(env["LOOM_NAMESPACE"], url, env["LOOM_OI_LOCAL_OWNER"], exports)
        env["LOOM_OI_PEERS"] = json.dumps({identity: peer})

    def check():
        result = api(
            url,
            "/api/v1/consumer/instances",
            env["LOOM_OI_LOCAL_WORKSPACE_TOKEN"],
            ca=ca,
            expected=identity,
        )
        if result.get("instance_id") != identity:
            raise RuntimeError("Unexpected OIS catalog")
        return [s for s in result["instances"] if s.get("ready", True)]

    # Standard installations already checked the pinned executor, app and all
    # authorized actions using the paginated consumer catalog.
    executor, workspace = verified, "not requested"
    if not verified:
        deadline = time.monotonic() + (2 if reuse else 30)
        while True:
            catalog = check()
            executor = any(
                s.get("app") == "code-mode" and any(a.get("source") == EXECUTE for a in s["actions"])
                for s in catalog
            )
            workspace = any(
                "loom.workspace.v1" in s.get("metadata", {}).get("capabilities", [])
                for s in catalog
            )
            if (executor and workspace) or time.monotonic() > deadline:
                break
            time.sleep(0.3)
    if executor and not reuse:
        peer["executor"]["instance_ref"] = next(
            row["id"] for row in catalog if row.get("app") == "code-mode"
            and any(a.get("source") == EXECUTE for a in row["actions"])
        )
        env["LOOM_OI_PEERS"] = json.dumps({identity: peer})
    print(
        "OIS catalog",
        identity,
        "executor",
        executor,
        "workspace",
        workspace,
        flush=True,
    )
    if not executor:
        print(
            "Check the code-mode package and its execute grant on OIC.",
            flush=True,
        )
    archive = bundle / "oic-windows-amd64.zip"
    if archive.is_file() and env.get("LOOM_OI_DEVICE_ISSUER"):
        env["LOOM_OI_WINDOWS_ARCHIVE"] = str(archive.resolve())
        digest = hashlib.sha256()
        with archive.open("rb") as source:
            for chunk in iter(lambda: source.read(1024 * 1024), b""):
                digest.update(chunk)
        env["LOOM_OI_WINDOWS_SHA256"] = digest.hexdigest()
        if not reuse and not ca and bind.startswith("127.0.0.1:"):
            env.setdefault("LOOM_RA_PUBLIC_URL", "http://" + bind)
            env.setdefault("LOOM_OI_PUBLIC_URL", url)
    proc = start(stack, [bundle / ("loom-harness" + EXT)], env)
    base = "http://127.0.0.1:" + bind.rsplit(":", 1)[-1]
    wait(
        lambda: api(base, "/health") if proc.poll() is None else sys.exit("RA exited"),
        "RA",
    )
    token = (root / "admin-token").read_text().strip()
    if not (root / "initialized").exists():
        # First-run initialization is owned by RA and shared by every launch mode.
        wait(lambda: api(base, "/api/agents", token) is not None, "initial Agent and OI catalog")
        provision(root / "initialized", "1")
    print(
        "WebUI", base + "/webui/", "Admin token file", root / "admin-token", flush=True
    )
    print(
        "Model configured",
        bool(
            json.loads(env.get("LOOM_MODEL_ROUTES") or "{}")
            or env.get("DEEPSEEK_API_KEY")
        ),
        flush=True,
    )
    return proc


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--state", type=Path, required=True)
    p.add_argument("--bundle", type=Path)
    p.add_argument("--workspace", type=Path)
    p.add_argument("--reuse-oi", action="store_true")
    p.add_argument(
        "--standard-oi",
        type=Path,
        metavar="ra-connection.json",
        help="Verify an existing standard OI installation and launch only RA",
    )
    p.add_argument(
        "--ra-management",
        type=Path,
        metavar="POLICY.json",
        help="Publish selected remote-agent actions on first combined startup (or set LOOM_RA_MANAGEMENT to the JSON policy)",
    )
    p.add_argument("--bind", default="127.0.0.1:7331")
    p.add_argument("--ois-port", type=int, default=OIS_PORT)
    p.add_argument(
        "--role", choices=["native", "init", "ra", "oic", "ois"], default="native"
    )
    args = p.parse_args()
    with ExitStack() as stack:
        running = launch(args, stack)
        if not running:
            return
        while all(p.poll() is None for p in running):
            time.sleep(0.5)
        raise RuntimeError("a managed component exited")


def launch(args, stack):
    os.umask(0o077)
    state = args.state.resolve()
    bundle = args.bundle.resolve() if args.bundle else None
    compose = args.role != "native"
    workspace = (args.workspace or state / "projects").resolve()
    paired = {}
    if getattr(args, "standard_oi", None):
        if args.reuse_oi or os.getenv("LOOM_OI_PEERS") or os.getenv("LOOM_AGENT_DEFAULTS_JSON"):
            raise ValueError("Use only one OI pairing and Agent defaults source")
        if args.role not in ("native", "ra"):
            raise ValueError("--standard-oi launches only RA")
        if __package__:
            from .standard_oi import from_file
        else:
            from standard_oi import from_file
        paired = from_file(args.standard_oi, os.environ.get("LOOM_OI_LOCAL_OWNER", "local"))
        if any(name in os.environ and os.environ[name] != value
               for name, value in paired.items() if name.startswith("LOOM_OI_")):
            raise ValueError("Existing OI settings conflict with the supplied connection")
    reuse = args.reuse_oi or bool(paired)
    if reuse:
        if args.role not in ("native", "ra"):
            raise ValueError("Only RA can be launched against an existing OIS")
        required = (
            "LOOM_OI_LOCAL_URL",
            "LOOM_OI_LOCAL_INSTANCE_ID",
            "LOOM_OI_LOCAL_WORKSPACE_TOKEN",
        )
        missing = [name for name in required if not (paired or os.environ).get(name)]
        if missing:
            raise ValueError("Missing OIS pairing settings: " + ", ".join(missing))
    elif not compose and not os.getenv("LOOM_REDIS_URL"):
        raise ValueError(
            "Set LOOM_REDIS_URL for a native installation, or use Docker Compose to provision Redis"
        )
    if args.role in ("init", "native") or reuse:
        url = "https://ois:25220" if compose else f"http://127.0.0.1:{args.ois_port}"
        file = getattr(args, "ra_management", None)
        text = os.getenv("LOOM_RA_MANAGEMENT")
        if file and text:
            raise ValueError("Use one RA management policy source")
        if reuse and (file or text):
            raise ValueError("Configure publications on the existing OIS instead")
        policy = file.read_text(encoding="utf-8-sig") if file else text
        management = (
            management_policy(json.loads(policy))
            if policy is not None and (file or policy)
            else None
        )
        initialize(
            state,
            workspace,
            url,
            compose=compose,
            reuse=reuse,
            connection=paired,
            management=management,
        )
    if args.role == "init":
        return
    if not bundle:
        raise ValueError("--bundle is required")

    def environment(role):
        env = dict(os.environ)
        if role == "ra":
            env.update(paired)
        if role != "ra":
            # Keep credentials for models and other services out of the host
            # process tree, even if the operator uses custom secret names.
            names = {
                "PATH",
                "HOME",
                "USER",
                "TMP",
                "TEMP",
                "TMPDIR",
                "LANG",
                "TZ",
                "SYSTEMROOT",
                "WINDIR",
                "USERPROFILE",
                "SYSTEMDRIVE",
                "COMSPEC",
                "HOMEDRIVE",
                "HOMEPATH",
                "PROGRAMFILES",
                "PROGRAMFILES(X86)",
                "PROGRAMW6432",
                "APPDATA",
                "LOCALAPPDATA",
                "PROGRAMDATA",
                "PATHEXT",
                "NUMBER_OF_PROCESSORS",
                "PROCESSOR_ARCHITECTURE",
                "USERNAME",
            }
            env = {
                k: v
                for k, v in env.items()
                if k.upper() in names or k.startswith("LC_")
            }
        env.update(json.loads((state / role / "env.json").read_text(encoding="utf-8")))
        if role == "ra":
            bind_event_sources(state / "ra", env)
        if reuse and env.get("LOOM_REDIS_URL"):
            env.setdefault("LOOM_REDIS_STREAM", f"loom:{env['LOOM_NAMESPACE']}:events")
        if not compose and not reuse:
            redis = os.environ["LOOM_REDIS_URL"]
            if role == "ois":
                env["OI_REDIS"] = os.getenv("OIS_REDIS_URL", redis)
                if db := os.getenv("LOOM_DATABASE_URL"):
                    env["OI_DATABASE"] = os.getenv("OIS_DATABASE_URL", db)
            if role in ("ra", "ois"):
                env["OI_LINK_REDIS"] = os.getenv("LOOM_PEER_REDIS_URL", redis)
        return env

    running = []
    if args.role == "ois" or (not compose and not reuse):
        root = state / "ois"
        running.append(
            start(
                stack,
                [
                    bundle / ("ois" + EXT),
                    "--config",
                    root / "ois.yaml",
                    "start",
                    "--foreground",
                ],
                environment("ois"),
            )
        )
    if args.role == "oic" or (not compose and not reuse):
        running.append(host(stack, state / "oic", bundle, environment("oic")))
    if args.role in ("ra", "native"):
        running.append(
            client(
                stack, state / "ra", bundle, environment("ra"), args.bind, reuse,
                verified=bool(paired),
            )
        )
    return running


if __name__ == "__main__":

    def interrupt(signum, frame):
        raise KeyboardInterrupt()

    signal.signal(signal.SIGTERM, interrupt)
    try:
        main()
    except KeyboardInterrupt:
        pass
