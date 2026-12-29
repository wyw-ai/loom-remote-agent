"""One-time offline migration of a combined deployment's RA publication.

Run with --state STATE for a dry run, then --apply with RA and OIS stopped.
Each file is backed up before any replacement. No Agent definitions are touched.
"""

import argparse
import json
import os
from pathlib import Path
import tempfile
from datetime import datetime, timezone

if __package__:
    from . import deploy
else:
    import deploy


# This mapping is confined to the offline converter. Every prior action remains
# a separate policy scope, even when the six public verbs group several scopes.
PREVIOUS = {
    "list_agents": ("inspect", "agent.list"),
    "get_agent": ("inspect", "agent.read"),
    "list_agent_revisions": ("inspect", "agent.history"),
    "preview_agent": ("preview", "agent.update"),
    "create_agent": ("apply", "agent.create"),
    "update_agent": ("apply", "agent.update"),
    "delete_agent": ("apply", "agent.delete"),
    "restore_agent": ("apply", "agent.restore"),
    "call_agent": ("dispatch", "agent.dispatch"),
    "list_sessions": ("inspect", "session.list"),
    "get_session": ("inspect", "session.read"),
    "create_session": ("apply", "session.create"),
    "update_session": ("apply", "session.update"),
    "send_message": ("dispatch", "session.dispatch"),
    "list_runs": ("track", "run.list"),
    "get_run": ("track", "run.read"),
    "control_run": ("control", "run.control"),
    "list_events": ("track", "run.events"),
    "list_tools": ("inspect", "capability.tools"),
    "list_toolsets": ("inspect", "capability.toolsets"),
    "list_workspaces": ("inspect", "capability.workspaces"),
    "list_capabilities": ("inspect", "capability.apps"),
    "list_models": ("inspect", "capability.models"),
    "list_plugins": ("inspect", "runtime.plugins"),
    "get_plugin": ("inspect", "runtime.plugin"),
    "install_plugin": ("apply", "runtime.install_plugin"),
    "update_plugin": ("apply", "runtime.update_plugin"),
    "refresh_catalog": ("control", "runtime.refresh"),
}


def convert(policy):
    if policy is None:
        return None
    names = policy["actions"]
    if not names or set(names) - PREVIOUS.keys() or "operations" in policy:
        raise ValueError("Unknown action or mixed publication formats")
    actions, operations = map(set, zip(*(PREVIOUS[name] for name in names)))
    if "apply" in actions:
        actions.add("preview")
    result = {**policy, "actions": sorted(actions), "operations": sorted(operations)}
    if "preview_agent" in names and "update_agent" not in names:
        # A preview-only delegation must never gain an update via some other write.
        result["preview_only"] = ["agent.update"]
    if "create_agent" in names:
        result["delegate"] = {
            "allowed_selection": [],
            "self_management": {"enabled": False, "fields": []},
            **policy.get("delegate", {}),
        }
    return deploy.management_policy(result)


def replace_private(path, data):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        tmp = Path(f.name)
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    try:
        tmp.chmod(0o600)
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def migrate(state, *, apply=False):
    exports = state / "ra" / "exports.json"
    if not exports.exists():
        raise ValueError("No combined deployment's ra/exports.json at --state")
    config = state / "ois" / "ois.yaml"
    env = state / "ois" / "env.json"
    token = state / "ois" / "home-token"
    targets = [exports, config, env]
    if token.exists():
        targets.append(token)
    if any(p.is_symlink() or p.parent.is_symlink() for p in targets):
        raise ValueError("Unexpected state symlink")
    original = {p: p.read_bytes() for p in targets}
    old, ois, settings = (json.loads(original[p]) for p in (exports, config, env))
    if old.keys() == {"management"}:
        deploy.validate_exports(old)
        return {"status": "current"}
    if old.keys() != {"management", "home"} or old["home"] not in (None, "OI_HOME"):
        raise ValueError("Unsupported publication file")
    policy = convert(old["management"])
    updated = {"management": policy}
    before = {}
    if old["management"]:
        before["remote-agent"] = (old["management"]["actions"], "OI_ACCESS")
    if old["home"]:
        before["ra-home"] = (["list_directory", "read_file", "write_file"], "OI_HOME")
    retained = []
    for grant in ois["instance_grants"]:
        app = grant.get("app")
        if grant.get("channel") != "ra-main" or app not in {"ra-home", "remote-agent"}:
            retained.append(grant)
            continue
        if before.pop(app, None) != (grant["actions"], grant["access"]["credential_env"]):
            raise ValueError("OIS grant disagrees with saved publication policy")
        if app == "remote-agent":
            retained.append({**grant, "actions": policy["actions"]})
    if before:
        raise ValueError("Missing OIS grants for saved publication policy")
    ois["instance_grants"] = retained
    settings.pop("OI_HOME", None)
    after = {k: json.dumps(v, indent=2).encode() for k, v in (
        (config, ois), (env, settings), (exports, updated)
    )}
    if token.exists():
        after[token] = None
    report = {"status": "planned", "actions": policy["actions"] if policy else [],
              "files": [str(p.relative_to(state)) for p in after]}
    if not apply:
        return report
    backup = state / ("publication-backup-" + datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S-%f"))
    backup.mkdir(mode=0o700)
    for name, raw in original.items():
        dest = backup / name.relative_to(state)
        dest.parent.mkdir(mode=0o700, exist_ok=True)
        replace_private(dest, raw)
        if dest.read_bytes() != raw or name.read_bytes() != raw:
            raise ValueError("Backup verification failed, or state changed")
    try:
        for path, data in after.items():
            if data is None:
                path.unlink()
            else:
                replace_private(path, data)
        if any((p.exists() if v is None else p.read_bytes() != v) for p, v in after.items()):
            raise RuntimeError("Post-migration verification failed")
    except BaseException:
        for path, data in original.items():
            replace_private(path, data)
        raise
    return {**report, "status": "migrated", "backup": str(backup)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state", required=True, type=Path)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    print(json.dumps(migrate(args.state.resolve(), apply=args.apply)))
