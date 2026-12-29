#!/usr/bin/env python3
"""Make cc-rs native archives deterministic, including unsorted source trees."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def archive(args):
    # cc-rs sends one or more cqD batches and a final sD for the symbol table.
    # Sorting each batch separately would still depend on directory enumeration.
    if len(args) != 2 or args[0] not in ("sD", "s"):
        subprocess.run(["ar", *args], check=True)
        return

    path = Path(args[1]).resolve()
    members = subprocess.check_output(["ar", "t", path], text=True).splitlines()
    ordered = sorted(members)
    if members == ordered:
        subprocess.run(["ar", "sD", path], check=True)
        return

    # Only plain, distinct object names can be round-tripped through extraction.
    if len(set(members)) != len(members) or any(
        Path(m).name != m or not m.endswith(".o") for m in members
    ):
        raise ValueError(f"Cannot reproducibly order archive members in {path}")
    with TemporaryDirectory(dir=path.parent) as tmp:
        subprocess.run(["ar", "x", path], cwd=tmp, check=True)
        subprocess.run(["ar", "rcsD", "ordered.a", *ordered], cwd=tmp, check=True)
        (Path(tmp) / "ordered.a").replace(path)


if __name__ == "__main__":
    archive(sys.argv[1:])
