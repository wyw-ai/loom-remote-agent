"""Build an immutable Linux server package in a fresh directory. No deployment credentials."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = "https://github.com/wyw-ai/loom-remote-agent"
ARTIFACT = "loom-harness"
CORE = "c403ff808e4cce23719bcbed5165181161cc6d65"


def clean_commit(path):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=path, text=True).strip()

    if Path(git("rev-parse", "--show-toplevel")).resolve() != path or git("status", "--porcelain"):
        raise SystemExit(f"Expected a clean checkout in {path}")
    return git("rev-parse", "HEAD")


def build(staging, commit):
    binary = staging / ARTIFACT
    target = "x86_64-unknown-linux-musl"
    cache = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    # cc-rs appends object batches before indexing each target-side archive.
    # Normalize across batches, without altering host tools or the Cargo registry.
    archiver = staging / "ordered-ar"
    shutil.copyfile(ROOT / "ci/ordered_ar.py", archiver)
    archiver.chmod(0o755)
    subprocess.run(
        ["cargo", "build", "--locked", "--release", "--target", target, "--bin", ARTIFACT,
         "--target-dir", cache],
        check=True, cwd=ROOT,
        env=dict(os.environ, LOOM_BUILD_COMMIT=commit, LOOM_CORE_COMMIT=CORE,
                 AR_x86_64_unknown_linux_musl=str(archiver),
                 CARGO_PROFILE_RELEASE_STRIP="symbols"),
    )
    shutil.copy2(cache / target / "release" / ARTIFACT, binary)
    return binary


def main(out):
    commit = clean_commit(ROOT)
    if os.environ.get("GITHUB_SHA", commit) != commit:
        raise SystemExit("Source commit differs from the triggering revision")
    if clean_commit(ROOT.parent / "loom-core") != CORE:
        raise SystemExit(f"Check out wyw-ai/loom-core at {CORE} beside the server repository")
    out.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=out.parent) as temporary:
        binary = build(Path(temporary), commit)
        if clean_commit(ROOT) != commit or clean_commit(ROOT.parent / "loom-core") != CORE:
            raise SystemExit("Source changed during the build")
        data = binary.read_bytes()
        if not data.startswith(b"\x7fELF\x02\x01") or data[18:20] != b"\x3e\x00":
            raise SystemExit("Expected an amd64 Linux binary")
        if commit.encode() not in data or CORE.encode() not in data:
            raise SystemExit("Build metadata missing")
        digest = hashlib.sha256(data).hexdigest()
        source = dict(schema=1, repository=REPOSITORY, commit=commit, artifact=ARTIFACT,
                      sha256=digest, size=len(data), platform="linux/amd64",
                      dependencies={"loom-core": CORE})
        out.mkdir()
        binary.replace(out / ARTIFACT)
        (out / "SHA256SUMS").write_bytes(f"{digest}  {ARTIFACT}\n".encode("ascii"))
        (out / "source.json").write_bytes((json.dumps(source, sort_keys=True) + "\n").encode())
        print(json.dumps(source))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    main(parser.parse_args().out.resolve())
