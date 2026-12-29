"""Verify a standard OI installation and pass its pinned apps to a new RA.

This module never installs anything, creates agents or stores credentials.
Import from_file() from a launcher, or use the CLI to check readiness.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import urllib.error
import urllib.parse
import urllib.request


class ConnectionError(RuntimeError):
    """Sanitized connection error suitable for an installer log."""


def _require(test, message):
    if not test:
        raise ConnectionError(message)


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def _read(origin, path, headers=None):
    # Keep discovery and authorization on the configured origin.
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}), _NoRedirect())
    try:
        request = urllib.request.Request(origin + path, headers=headers or {})
        with client.open(request, timeout=8) as response:
            data = json.load(response)
    except urllib.error.HTTPError as error:
        error.close()
        raise ConnectionError(f"OIS {path.split('?')[0]} returned HTTP {error.code}") from None
    except (OSError, ValueError):
        raise ConnectionError(f"OIS {path.split('?')[0]} is unavailable or invalid") from None
    _require(isinstance(data, dict), "Invalid OIS response")
    return data


def _workspace(row, instance_id, channel, workspace_id):
    """Pin discovery to the same project key used by RA's OI catalog."""
    manager = "workspace-manager"
    meta = row.get("metadata")
    host = row.get("host_id", row.get("host"))
    _require(isinstance(meta, dict) and isinstance(meta.get("capabilities"), list)
             and "loom.workspace.v1" in meta["capabilities"]
             and meta.get("workspace_id") == workspace_id and meta.get("manager_ref") == manager
             and host == channel and row.get("host", host) == host
             and row.get("revision") and row["revision"] == meta.get("binding_revision"),
             "Unexpected standard workspace identity or revision")
    actions = set()
    for item in row["actions"]:
        source = item.get("source") if isinstance(item, dict) else None
        name = item.get("name") if isinstance(item, dict) else None
        _require(isinstance(source, dict) and source.get("channel") == channel
                 and item.get("host", host) == host and source.get("app")
                 and isinstance(name, str) and name and source.get("action") == name
                 and name not in actions, "Unexpected standard workspace member")
        if source["app"] != manager:
            actions.add(name)
    _require({"read_file", "write_file", "list_skills", "exec_command"} <= actions,
             "Check the standard workspace file, Skills and Shell grants")
    # api/oi_connect.rs::enable and catalog/oi_workspace.rs::capability_ref.
    plugin = "oi-" + hashlib.sha256(instance_id.encode()).hexdigest()[:16]
    key = [instance_id, host, channel, row["id"], manager, workspace_id]
    digest = hashlib.sha256(json.dumps(key, separators=(",", ":")).encode()).hexdigest()
    return {"ref": f"{plugin}:{digest}:{workspace_id}", "actions": sorted(actions)}


def _check(origin, instance_id, token, channel, targets):
    marker = _read(origin, "/.well-known/loom-oi")
    _require(marker.get("protocol") == "loom-oi-connect.v1"
             and marker.get("instance_id") == instance_id,
             "OIS identity changed. Check the selected installation")
    headers = {
        "Authorization": "Bearer " + token,
        "Loom-Expected-Instance": instance_id,
    }
    params = {"limit": 50}
    rows = []
    seen = set()
    ids = {ref for ref, _, _ in targets}
    while True:
        catalog = _read(origin, "/api/v1/consumer/instances?" +
                        urllib.parse.urlencode(params), headers)
        page = catalog.get("instances")
        _require(catalog.get("instance_id") == instance_id and isinstance(page, list),
                 "Unexpected OIS consumer catalog")
        rows.extend(r for r in page if isinstance(r, dict) and r.get("id") in ids)
        cursor = catalog.get("next_cursor")
        if not cursor:
            break
        _require(isinstance(cursor, str) and cursor not in seen and len(seen) < 1000,
                 "Invalid OIS catalog cursor")
        seen.add(cursor)
        params["cursor"] = cursor
    for ref, app, required in targets:
        matches = [r for r in rows if r["id"] == ref]
        _require(len(matches) == 1, f"Check OIS registration and grants for {app}")
        row = matches[0]
        _require(row.get("ready") is True and row.get("app") == app
                 and row.get("channel") == channel and isinstance(row.get("actions"), list),
                 f"Expected {app} instance is not ready")
        for name in required:
            source = {"channel": channel, "app": app, "action": name}
            _require(sum(isinstance(op, dict) and op.get("source") == source
                         for op in row["actions"]) == 1,
                     f"Check the {app} consumer grant for {name}")
    return {row["id"]: row for row in rows}


def environment(*, origin, instance_id, realm, link_key, redis_url, consumer_token,
                executor_ref, devops_ref, actions, peer="ra", endpoint="ois",
                channel="server", owner="local", version=1, workspace_id=None):
    """Return a child-process environment overlay. Never print or persist it."""
    _require(type(version) is int and version == 1, "Unsupported RA connection version")
    _require(all(isinstance(v, str) and v.strip() and not any(c in v for c in "\n\r\0")
                 for v in (origin, redis_url, link_key, consumer_token, owner)),
             "Missing or invalid RA connection settings")
    _require(isinstance(actions, list) and actions and executor_ref != devops_ref
             and all(isinstance(v, str) and re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,127}", v)
                     for v in [instance_id, realm, peer, endpoint, channel,
                               executor_ref, devops_ref, *actions])
             and len(set(actions)) == len(actions), "Invalid RA application selectors")
    try:
        origin = origin.rstrip("/")
        url = urllib.parse.urlsplit(origin)
        redis = urllib.parse.urlsplit(redis_url)
        _require(url.hostname and url.port != 0 and not (url.username or url.password
                 or url.path or url.query or url.fragment or "@" in url.netloc)
                 and (url.scheme == "https" or
                      (url.scheme == "http" and url.hostname in ("localhost", "127.0.0.1", "::1"))),
                 "Use a loopback HTTP or HTTPS OIS origin")
        _require(redis.scheme in ("redis", "rediss") and redis.hostname and redis.port != 0,
                 "Invalid OI transport address")
    except ValueError:
        raise ConnectionError("Invalid OI connection address") from None
    targets = [
        (executor_ref, "code-mode", ["execute"]), (devops_ref, "loom-devops", actions),
    ]
    if workspace_id is not None:
        _require(isinstance(workspace_id, str) and re.fullmatch(r"ws_[0-9a-f]{32}", workspace_id),
                 "Invalid standard workspace ID")
        project_ref = "workspace-manager-" + workspace_id
        targets.append((project_ref, "workspace-manager", []))
    rows = _check(origin, instance_id, consumer_token, channel, targets)
    native = {
        "realm": realm, "origin": origin, "peer": peer, "endpoint": endpoint,
        "key_env": "LOOM_OI_STANDARD_LINK", "redis_url_env": "LOOM_OI_STANDARD_REDIS",
        "consumer_token_env": "LOOM_OI_LOCAL_WORKSPACE_TOKEN",
        "executor": {
            "instance_ref": executor_ref, "action": "execute",
            "expected_source": {"channel": channel, "app": "code-mode", "action": "execute"},
        },
    }
    initial = {"ois_instance_id": instance_id, "instance_ref": devops_ref,
               "app": "loom-devops", "channel": channel, "actions": actions}
    policy = {"initial_apps": [initial]}
    if workspace_id is not None:
        policy["discover"] = [_workspace(rows[project_ref], instance_id, channel, workspace_id)]
    return {
        "LOOM_NAMESPACE": realm, "LOOM_OI_LOCAL_OWNER": owner,
        "LOOM_OI_LOCAL_URL": origin, "LOOM_OI_LOCAL_INSTANCE_ID": instance_id,
        "LOOM_OI_STANDARD_LINK": link_key, "LOOM_OI_STANDARD_REDIS": redis_url,
        "LOOM_OI_LOCAL_WORKSPACE_TOKEN": consumer_token,
        "LOOM_OI_PEERS": json.dumps({instance_id: native}),
        "LOOM_AGENT_DEFAULTS_JSON": json.dumps({owner: policy}),
    }


def from_file(path, owner="local"):
    """Read a private ra-connection.json supplied by the OI installer."""
    try:
        path = Path(path)
        _require(not path.is_symlink(), "RA connection file must not be a symbolic link")
        with path.open("rb") as handle:
            info = os.fstat(handle.fileno())
            _require(stat.S_ISREG(info.st_mode)
                     and (os.name == "nt" or not info.st_mode & 0o077),
                     "RA connection must be a private file (0600)")
            record = json.load(handle)
    except (ValueError, OSError):
        raise ConnectionError("Cannot read RA connection file") from None
    _require(isinstance(record, dict) and "version" in record, "Invalid RA connection file")
    try:
        return environment(**record, owner=owner)
    except TypeError:
        raise ConnectionError("Missing or unknown fields in RA connection file") from None


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--connection", type=Path, required=True)
    parser.add_argument("--owner", default="local")
    options = parser.parse_args()
    try:
        checked = from_file(options.connection, options.owner)
    except ConnectionError as error:
        parser.exit(1, f"{error}\n")
    print("Ready", checked["LOOM_OI_LOCAL_INSTANCE_ID"], "code-mode", "loom-devops")
