"""Export an OIS device migration plan from the pre-upgrade RA admin API.

See docs/device-subject-migration.md. Only --apply-allowed can write to RA.
"""

import argparse
import base64
import hashlib
import json
import os
import re
import sys
from pathlib import Path
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener


def subject(version, value):
    raw = json.dumps([version, value], ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()


def old_subject(owner, agent):
    parts = [base64.urlsafe_b64encode(s.encode()).decode().rstrip("=") for s in (owner, agent)]
    return subject("workspace-device-v1", "actor1." + ".".join(parts))


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def client(origin):
    url = urlsplit(origin)
    if (not url.hostname or url.username is not None or url.path or url.query or url.fragment
            or "\\" in origin or (url.scheme != "https" and not (
                url.scheme == "http" and url.hostname in {"localhost", "127.0.0.1", "::1"}))):
        raise ValueError("--ra requires an HTTPS origin or HTTP loopback origin")
    token = os.environ.get("RA_ADMIN_TOKEN")
    if not token or not token.isascii() or not token.isprintable() or " " in token:
        raise ValueError("Set RA_ADMIN_TOKEN for this owner")
    opener = build_opener(NoRedirect())

    def request(path, patch=None):
        req = Request(origin + "/api/" + path, method="GET" if patch is None else "PATCH",
                      headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
                      data=None if patch is None else json.dumps(patch).encode())
        with opener.open(req, timeout=30) as response:
            return json.load(response)

    return request


def selection_review(agent, capabilities):
    # Setting allowed_selection replaces *all* implicit OI access, including
    # unrelated workspaces. Snapshot only the effective rows, never ?all=true.
    allowed, visible = [], {}
    for row in capabilities:
        ref = row["ref"]
        actions = sorted(item["id"] for item in row["actions"])
        if (not ref or ref in visible or row["ready"] is not True or not actions
                or not all(actions) or len(set(actions)) != len(actions)
                or not isinstance(row["whole"], bool)):
            raise ValueError(f"Invalid or ambiguous capability for {agent['id']}")
        visible[ref] = {"host": row.get("host"), "name": row["name"], "actions": actions}
        allowed.append({"ref": ref} if row["whole"] else {"ref": ref, "actions": actions})
    for default in agent.get("default_selection", []):
        ref = default["ref"]
        if (ref not in visible or not set(default.get("actions", [])) <= set(visible[ref]["actions"])
                or ("actions" not in default and default not in allowed)):
            raise ValueError(f"Unavailable default for {agent['id']}; restore its publication first")
    if not agent["revision"] or not isinstance(agent["revision"], str):
        raise ValueError("Missing Agent revision")
    return {"visible": visible, "default_selection": agent.get("default_selection", []),
            "patch": {"expected_revision": agent["revision"], "allowed_selection": allowed}}


def prepare(args, api):
    identity = api("identity")
    if not args.owner.strip() or identity.get("admin") is not True or identity["owner"] != args.owner:
        raise ValueError("Expected this owner's administrator")
    if not args.instance_id or not any(
        c.get("connected") is True and c.get("instance_id") == args.instance_id
        for c in api("oi/local")["candidates"]
    ):
        raise ValueError("Expected a connected local OIS with this instance_id")

    sources, seen = {}, set()
    for agent_id, host in args.device:
        if (not re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9._-]{0,127}", agent_id)
                or not re.fullmatch(r"host-[a-zA-Z0-9._-]+", host) or host in seen):
            raise ValueError("Expected a valid Agent ID and a unique host_id per device")
        seen.add(host)
        sources.setdefault(agent_id, []).append(host)

    devices = []
    review = {"ra": args.ra, "owner": args.owner, "instance_id": args.instance_id,
              "sources": sources, "agents": {}}
    target = subject("workspace-device-owner-v2", args.owner)
    for agent_id, hosts in sources.items():
        path = "agents/" + agent_id
        agent = api(path)
        if agent["id"] != agent_id or agent["owner"] != args.owner:
            raise ValueError(f"Wrong Agent or owner for {agent_id}")
        rows = api(path + "/device-apps")["items"]
        implicit = "allowed_selection" not in agent
        materialize = implicit and (args.review_allowed or args.apply_allowed)
        for host in hosts:
            matches = [row for row in rows if row["host"] == host]
            if len(matches) != 1 or matches[0]["channel"] != host:
                raise ValueError(f"Expected exactly one enrollment for {agent_id} / {host}")
            if materialize and matches[0]["online"] is not True:
                raise ValueError(f"Bring {host} online before reviewing its capabilities")
            devices.append({"host_id": host, "from": old_subject(args.owner, agent_id), "to": target})
        if materialize:
            review["agents"][agent_id] = selection_review(agent, api(path + "/capabilities"))
        elif implicit:
            print(f"{agent_id}: implicit device access will expire. Consider --review-allowed.", file=sys.stderr)
    return {"instance_id": args.instance_id, "devices": devices}, review


def save(path, value):
    with open(path, "x", encoding="utf-8", opener=lambda p, f: os.open(p, f, 0o600)) as stream:
        json.dump(value, stream, ensure_ascii=False, indent=2)
        stream.write("\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--ra", required=True)
    parser.add_argument("--owner", required=True)
    parser.add_argument("--instance-id", required=True)
    parser.add_argument("--device", required=True, nargs=2, action="append", metavar=("AGENT_ID", "HOST_ID"))
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--output", type=Path, help="New file for ois migrate-device-subject --input @FILE")
    mode.add_argument("--apply-allowed", type=Path, help="Recheck a reviewed file, then PATCH old RA")
    parser.add_argument("--review-allowed", type=Path, help="Also export proposed Agent changes for review")
    args = parser.parse_args(argv)
    if args.apply_allowed and args.review_allowed:
        parser.error("--review-allowed requires --output")
    args.ra = args.ra.rstrip("/")
    api = client(args.ra)
    plan, review = prepare(args, api)
    if args.output:
        save(args.output, plan)
        if args.review_allowed:
            save(args.review_allowed, review)
        return

    # Recompute the entire batch before writing. Never submit a patch from disk.
    if json.loads(args.apply_allowed.read_text(encoding="utf-8")) != review:
        raise ValueError("Review differs from current RA state or requested devices. Export again.")
    for agent_id, entry in review["agents"].items():
        if entry["patch"]["allowed_selection"]:
            api("agents/" + agent_id, entry["patch"])
            print(f"Updated allowed_selection for {agent_id}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError) as exc:
        sys.exit(f"Device migration stopped: {exc}")
