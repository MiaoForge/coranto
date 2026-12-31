"""Detect which CI modules need to run for a GitHub Actions event."""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
from collections.abc import Callable, Iterable
from pathlib import Path

ALL_MODULES = (
    "run_scripts",
    "run_hygiene",
    "run_rust",
    "run_frontend",
    "run_tauri",
    "run_packages",
)

SHARED_INFRA_FILES = frozenset({
    ".github/workflows/ci.yml",
    ".github/scripts/detect_ci_changes.py",
})

SCRIPTS_PREFIXES = (".github/scripts/",)
HYGIENE_FILES = frozenset({"AGENTS.md", "docs/README.md"})
HYGIENE_PREFIXES = ("design/prototype/",)
RUST_WORKSPACE_FILES = frozenset({"Cargo.toml", "Cargo.lock"})
RUST_PREFIXES = ("crates/",)
# Only `coranto-core` derives `ts_rs::TS` and exports bindings into `frontend/src/generated/`.
TS_RS_EXPORT_PREFIXES = ("crates/coranto-core/",)
FRONTEND_PREFIXES = ("frontend/",)
# `src-tauri` is an independent Cargo workspace with its own lockfile.
TAURI_PREFIXES = ("src-tauri/",)


def all_modules(enabled: bool = True) -> dict[str, bool]:
    """Return a module flag map with every module set to `enabled`."""
    return {name: enabled for name in ALL_MODULES}


def normalize_path(path: str) -> str:
    """Normalize a repository-relative path for prefix and equality checks."""
    normalized = path.replace("\\", "/").strip()
    while normalized.startswith("./"):
        normalized = normalized[2:]
    return normalized


def is_valid_sha(sha: str | None) -> bool:
    """Return True when `sha` is non-empty and not an all-zero placeholder."""
    if not sha:
        return False
    cleaned = sha.strip()
    return bool(cleaned) and set(cleaned) != {"0"}


def classify_changes(paths: Iterable[str]) -> dict[str, bool]:
    """Map changed repository-relative paths to required CI module flags."""
    result = all_modules(False)
    for raw_path in paths:
        path = normalize_path(raw_path)
        if not path:
            continue
        if path in SHARED_INFRA_FILES:
            return all_modules(True)
        if path.startswith(SCRIPTS_PREFIXES):
            result["run_scripts"] = True
        if path in HYGIENE_FILES or path.startswith(HYGIENE_PREFIXES):
            result["run_hygiene"] = True
        if path in RUST_WORKSPACE_FILES or path.startswith(RUST_PREFIXES):
            result["run_rust"] = True
        if path in RUST_WORKSPACE_FILES or path.startswith(TS_RS_EXPORT_PREFIXES):
            result["run_frontend"] = True
        if path.startswith(FRONTEND_PREFIXES):
            result["run_frontend"] = True
        if path.startswith("docs/release/releasenote-") or path in {
            ".github/workflows/linux-packages.yml",
            ".github/workflows/release.yml",
            ".github/scripts/publish_release.py",
            ".github/scripts/linux_release.py",
            ".github/scripts/sign_updates.sh",
            "src-tauri/update-key.hex",
            ".github/scripts/release_candidate.py",
            ".github/scripts/check_linux_packages.sh",
            "src-tauri/scripts/prepare-sidecars.sh",
            "src-tauri/tauri.conf.json",
            "src-tauri/tauri.linux.conf.json",
        }:
            result["run_packages"] = True
        if path.startswith(TAURI_PREFIXES):
            result["run_tauri"] = True
    return result


def diff_changed_files(base_sha: str, head_sha: str) -> list[str]:
    """List changed files between `base_sha` and `head_sha` using merge-base diff."""
    proc = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", "-z", f"{base_sha}...{head_sha}"],
        check=True,
        capture_output=True,
        timeout=30,
    )
    decoded = proc.stdout.decode("utf-8", errors="strict")
    return [entry for entry in decoded.split("\0") if entry]


def detect_changes(
    event_name: str,
    base_sha: str | None = None,
    head_sha: str | None = None,
    *,
    diff_fn: Callable[[str, str], list[str]] | None = None,
) -> tuple[dict[str, bool], str]:
    """Determine CI module flags and a short human-readable reason."""
    if event_name == "push":
        return all_modules(True), "push event runs all modules"
    if event_name == "workflow_dispatch":
        return all_modules(True), "workflow_dispatch runs all modules"
    if event_name != "pull_request":
        return all_modules(True), f"unrecognized event '{event_name}' runs all modules"

    if not is_valid_sha(base_sha) or not is_valid_sha(head_sha):
        return all_modules(True), "missing or empty base/head SHA; falling back to all modules"

    assert base_sha is not None and head_sha is not None
    active_diff = diff_changed_files if diff_fn is None else diff_fn
    try:
        changed = active_diff(base_sha.strip(), head_sha.strip())
    except (subprocess.SubprocessError, OSError, UnicodeDecodeError) as exc:
        return all_modules(True), f"git diff failed ({exc}); falling back to all modules"

    if not changed:
        return all_modules(True), "empty diff; falling back to all modules"

    return classify_changes(changed), f"classified {len(changed)} changed file(s)"


def format_outputs(flags: dict[str, bool]) -> str:
    """Format module flags as GitHub Actions output key=value lines."""
    return "".join(f"{name}={'true' if flags[name] else 'false'}\n" for name in ALL_MODULES)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--event-name",
        default=os.environ.get("GITHUB_EVENT_NAME", ""),
        help="GitHub event name (defaults to GITHUB_EVENT_NAME).",
    )
    parser.add_argument("--base-sha", default=os.environ.get("BASE_SHA"), help="PR base commit SHA.")
    parser.add_argument("--head-sha", default=os.environ.get("HEAD_SHA"), help="PR head commit SHA.")
    parser.add_argument(
        "--github-output",
        default=os.environ.get("GITHUB_OUTPUT"),
        help="Path to write GitHub Actions outputs (defaults to GITHUB_OUTPUT).",
    )
    args = parser.parse_args(argv)

    flags, reason = detect_changes(args.event_name, args.base_sha, args.head_sha)
    output_text = format_outputs(flags)

    print(f"Change detection: {reason}", flush=True)
    print(output_text, end="", flush=True)

    if args.github_output:
        output_path = Path(args.github_output)
        with output_path.open("a", encoding="utf-8") as fh:
            fh.write(output_text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
