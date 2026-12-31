#!/usr/bin/env bash
# Inspect without installing packages or starting a graphical session.
set -euo pipefail
cd "$1"
sha256sum --check --strict SHA256SUMS
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp"/{deb,rpm,server}
deb=( *.deb )
data="$(ar t "${deb[0]}" | grep '^data\.tar\.')"
ar p "${deb[0]}" "$data" | bsdtar -xf - -C "$tmp/deb"
bsdtar -xf ./*.rpm -C "$tmp/rpm"
appimage=( "$PWD"/*.AppImage )
(cd "$tmp" && "${appimage[0]}" --appimage-extract >/dev/null)
for root in "$tmp"/{deb,rpm,squashfs-root}; do
  for bin in coranto-desktop corantod coranto-mcp-stdio coranto-landlock-exec; do
    test -x "$root/usr/bin/$bin" || { echo "Missing $bin in $root" >&2; exit 1; }
  done
  find "$root/usr" -path '*/dist/index.html' -size +0c -print | grep .
done
mkdir "$tmp/portable"
tar -xzf ./coranto-v*.tar.gz -C "$tmp/portable"
test -s "$tmp/portable/usr/lib/Coranto/dist/index.html"
for bin in coranto-desktop corantod coranto-mcp-stdio coranto-landlock-exec; do
  test -x "$tmp/portable/usr/bin/$bin"
done
tar -xzf ./coranto-server-*.tar.gz -C "$tmp/server"
cd "$tmp"/server/coranto-server-*
export HOME="$tmp/home" PATH="$PWD:$PATH"
mkdir -p "$HOME"
./corantod --version
python3 - <<'PY'
import json
import subprocess
import time
import urllib.request
from pathlib import Path

ready = Path.home() / "ready.json"
daemon = subprocess.Popen(["./corantod", "--bind", "127.0.0.1:0", "--static-dir", "dist",
                           "--ready-file", str(ready)])
try:
    deadline = time.monotonic() + 30
    while not ready.exists():
        if daemon.poll() is not None or time.monotonic() >= deadline:
            raise SystemExit("Packaged daemon did not start")
        time.sleep(0.1)
    addr = json.loads(ready.read_text())["listen_addr"]
    with urllib.request.urlopen(f"http://{addr}/api/v1/health", timeout=5) as r:
        if r.status != 200:
            raise SystemExit("Health check failed")
    with urllib.request.urlopen(f"http://{addr}/", timeout=5) as r:
        if r.read() != Path("dist/index.html").read_bytes():
            raise SystemExit("Packaged frontend was not served")
finally:
    daemon.terminate()
    try:
        daemon.wait(timeout=10)
    except subprocess.TimeoutExpired:
        daemon.kill()
        daemon.wait()
        raise
PY
