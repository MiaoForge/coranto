"""Publish a stable release without a draft, then promote the complete download set."""

import hashlib
import json
import subprocess
import sys
import time
from pathlib import Path

RELEASES = "repos/{owner}/{repo}/releases"


def api(endpoint, method="GET", payload=None):
    command = ["gh", "api", endpoint, "--method", method]
    if payload is not None:
        command.extend(["--input", "-"])
    # Retrying reads and setting Latest is safe. Never repeat a creation request
    # when its response was lost.
    for attempt in range(3):
        try:
            return json.loads(subprocess.check_output(
                command, input=json.dumps(payload) if payload is not None else None, text=True
            ))
        except subprocess.CalledProcessError:
            if method == "POST" or attempt == 2:
                raise
            time.sleep(5)


def publish(tag, sha, assets):
    # Drafts do not necessarily have a Git tag. Never adopt or publish one.
    existing = subprocess.check_output([
        "gh", "api", "--paginate", RELEASES + "?per_page=100", "--jq", ".[].tag_name",
    ], text=True).splitlines()
    if tag in existing:
        raise ValueError(f"Release already exists for {tag}")

    expected = {}
    for path in sorted(assets.iterdir()):
        with path.open("rb") as stream:
            expected[path.name] = "sha256:" + hashlib.file_digest(stream, "sha256").hexdigest()
    notes = (assets / f"releasenote-{tag}.md").read_text(encoding="utf-8")
    # gh release create with attachments always creates a temporary draft.
    release = api(RELEASES, "POST", {
        "tag_name": tag, "target_commitish": sha, "name": f"Coranto {tag}", "body": notes,
        "draft": False, "prerelease": False, "make_latest": "false",
    })
    endpoint = f"{RELEASES}/{release['id']}"
    for attempt in range(4):
        uploaded = {item["name"]: item.get("digest") for item in release["assets"]}
        if not uploaded.items() <= expected.items():
            raise ValueError("Unexpected release asset or digest")
        if uploaded == expected:
            api(endpoint, "PATCH", {"make_latest": "true"})
            return
        if attempt == 3:
            raise RuntimeError(f"Incomplete downloads for {tag}")
        if attempt:
            time.sleep(5 * attempt)
        # A failed batch may already have uploaded some files. Never clobber them.
        missing = [str(assets / name) for name in expected if name not in uploaded]
        try:
            subprocess.run(["gh", "release", "upload", tag, *missing], check=True)
        except subprocess.CalledProcessError:
            print("Checking remaining assets after interrupted upload", file=sys.stderr)
        release = api(endpoint)


if __name__ == "__main__":
    publish(sys.argv[1], sys.argv[2], Path("assets"))
