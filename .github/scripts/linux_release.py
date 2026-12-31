"""Stage Linux x86_64 release assets from a clean Tauri release build."""

import argparse
import hashlib
import json
import re
import shutil
import tarfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TARGET = "x86_64-unknown-linux-gnu"
PROGRAMS = ("corantod", "coranto-mcp-stdio", "coranto-landlock-exec")
FORMATS = {"deb": ".deb", "rpm": ".rpm", "appimage": ".AppImage"}


def version(root: Path, tag: str | None = None) -> str:
    desktop = root / "src-tauri"
    versions = {
        tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"],
        tomllib.loads((desktop / "Cargo.toml").read_text())["package"]["version"],
        json.loads((desktop / "tauri.conf.json").read_text())["version"],
        json.loads((root / "frontend/package.json").read_text())["version"],
    }
    if len(versions) != 1:
        raise ValueError(f"Component versions disagree: {sorted(versions)}")
    expected = "v" + versions.pop()
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", expected):
        raise ValueError("Expected a stable vMAJOR.MINOR.PATCH version")
    if tag is not None and tag != expected:
        raise ValueError(f"Expected tag {expected}, got {tag}")
    return expected


def required(path: Path) -> Path:
    if path.is_symlink() or not path.is_file() or not path.stat().st_size:
        raise ValueError(f"Missing or empty release input: {path}")
    return path


def stage(root: Path, out: Path, tag: str) -> None:
    desktop = root / "src-tauri"
    prefix = f"coranto-{tag}-linux-x86_64"
    packages = {}
    for kind, suffix in FORMATS.items():
        matches = list((desktop / "target/release/bundle" / kind).glob("*" + suffix))
        expected = (f"Coranto-{tag[1:]}-1.x86_64.rpm" if kind == "rpm"
                    else f"Coranto_{tag[1:]}_amd64{suffix}")
        if len(matches) != 1 or matches[0].name != expected:
            raise ValueError(f"Expected exactly one {tag} {kind} package, got {matches}")
        packages[prefix + suffix] = required(matches[0])

    notes = root / "docs/release"
    stem = f"releasenote-{tag}"
    packages[stem + ".md"] = required(notes / f"{stem}.md")
    for translation in notes.glob(f"{stem}-*.md"):
        if re.fullmatch(r"[a-z]{2,3}(?:-[A-Za-z0-9]+)*", translation.stem[len(stem) + 1:]):
            packages[translation.name] = required(translation)

    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        raise ValueError(f"Refusing to mix artifacts in {out}")
    for name, source in packages.items():
        shutil.copy2(source, out / name)

    server = f"coranto-server-{tag}-linux-x86_64"
    dist = root / "frontend/dist"
    if dist.is_symlink():
        raise ValueError("Unexpected link to dist")
    required(dist / "index.html")
    with tarfile.open(out / f"{server}.tar.gz", "w:gz") as archive:
        for binary in PROGRAMS:
            src = required(desktop / "binaries" / f"{binary}-{TARGET}")
            if not src.stat().st_mode & 0o111:
                raise ValueError(f"Not executable: {src}")
            archive.add(src, f"{server}/{binary}")
        for path in sorted(dist.rglob("*")):
            if path.is_symlink():
                raise ValueError(f"Unexpected link in dist: {path}")
            if path.is_file():
                archive.add(path, f"{server}/dist/{path.relative_to(dist).as_posix()}")
        archive.add(required(root / "LICENSE"), f"{server}/LICENSE")
        archive.add(required(root / "docs/deployment.md"), f"{server}/deployment.md")

    # Match the user-local Linux layout, including the daemon and bundled UI.
    with tarfile.open(out / f"{prefix}.tar.gz", "w:gz") as archive:
        shell = required(desktop / "target/release/coranto-desktop")
        archive.add(shell, "usr/bin/coranto-desktop")
        for binary in PROGRAMS:
            archive.add(desktop / "binaries" / f"{binary}-{TARGET}", f"usr/bin/{binary}")
        archive.add(dist, "usr/lib/Coranto/dist")
        archive.add(root / "LICENSE", "usr/share/licenses/coranto/LICENSE")

    checksums = []
    for asset in sorted(out.iterdir()):
        with asset.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        checksums.append(f"{digest}  {asset.name}\n")
    (out / "SHA256SUMS").write_text("".join(checksums))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--tag")
    parser.add_argument("--stage", type=Path)
    args = parser.parse_args()
    release = version(ROOT, args.tag)
    if args.stage:
        stage(ROOT, args.stage, release)
    print(release)
