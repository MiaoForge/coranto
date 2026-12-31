# Deployment & Access Modes

Coranto serves the exact same React UI, HTTP API (`/api/v1/*`), and WebSocket
event stream (`/api/v1/ws`) from `corantod` across all three supported access
modes. State, SQLite persistence, CLI orchestration, sandboxing, and outbound
safeguards always live on the machine running `corantod`.

## 1. Local Browser (Direct Connect)

Run `corantod` locally bound to loopback and open the URL in any modern
browser:

```sh
./target/debug/corantod --static-dir frontend/dist
```

Open **`http://127.0.0.1:3737`**.

For frontend development with Vite hot module replacement (HMR), run the
daemon and Vite dev server in separate terminals:

```sh
cargo run -p corantod
pnpm --dir frontend dev
```

Open **`http://127.0.0.1:5173`** (Vite proxies `/api` and WebSockets to
`CORANTO_API_TARGET`, defaulting to `http://127.0.0.1:3737`).

## 2. Remote Build Machine over SSH Port Forwarding

If your repositories, compilers, or Linux sandbox live on a remote workstation
or build server, run `corantod` bound to loopback on the remote host and
forward the port over SSH:

```sh
# On the remote build machine
./target/debug/corantod --static-dir frontend/dist --bind 127.0.0.1:3737

# On your local machine
ssh -N -L 13737:127.0.0.1:3737 user@remote-host
```

Open **`http://localhost:13737`** or **`http://127.0.0.1:13737`** locally.

- All SQLite data (`~/.coranto/coranto.db`), worktrees (`~/.coranto/wt/`),
  managed bare repositories (`$XDG_DATA_HOME/coranto/repositories/`), and logs
  (`~/.coranto/logs/`) remain on the remote machine.
- The SSH tunnel preserves matching `Host` and `Origin` headers on the
  forwarded loopback port, so Coranto's same-origin session and CSRF
  protections work out of the box without exposing `corantod` to the network.
- Disconnecting your browser or SSH tunnel does not cancel an in-progress
  repository sync on the remote daemon.

> **Non-loopback binds:** Binding `corantod` to a non-loopback address is
> refused by default. If you explicitly pass `--allow-non-loopback`, Coranto
> automatically requires a bootstrap secret (`AuthGate`) and you are
> responsible for TLS and network-level access control. SSH port forwarding is
> strongly preferred.

## 3. Tauri v2 Desktop App (`coranto-desktop`)

`src-tauri/` is a thin, standalone Tauri v2 desktop shell that:

- Probes your login-shell `PATH` (with secret environment variables scrubbed)
  so desktop launches find `git`, `gh`, `lei`, `b4`, and local ACP CLIs.
- Spawns `corantod` on an ephemeral loopback port (`127.0.0.1:0`) and waits
  for structured readiness via `--ready-file`.
- Navigates the WebView to `http://127.0.0.1:<port>/` with least-privilege
  Tauri capabilities (`core:default` only; no filesystem/shell/HTTP plugins).
- Tears down the `corantod` process group cleanly (`SIGTERM` → grace →
  `SIGKILL`) when the app exits.

### macOS

Install Xcode Command Line Tools (`xcode-select --install`), Node.js 22+, pnpm 10
and current stable Rust. The desktop lockfile requires Rust 1.97 or newer. From the
repository root, build a locally signed app for the current Mac with

```sh
export CARGO_PROFILE_RELEASE_STRIP=none
pnpm --dir frontend install --frozen-lockfile
src-tauri/scripts/prepare-sidecars.sh
(cd src-tauri && npm exec --yes --package=@tauri-apps/cli@2.13.1 -- tauri build --ci --bundles app -- --locked)
codesign --verify --deep --strict src-tauri/target/release/bundle/macos/Coranto.app
open src-tauri/target/release/bundle/macos/Coranto.app
```

Quit any browser-mode daemon using the same database before opening the app.
This uses ad hoc signing for local use. The app includes the web UI, daemon and MCP
bridge. It has no Developer ID signature or notarization. For browser-only use, follow
[Getting Started](getting-started.md). Keep `CARGO_PROFILE_RELEASE_STRIP=none` if
release builds report a misaligned LINKEDIT string pool while loading a Rust macro.

The daemon probes the system's `/usr/bin/sandbox-exec` before launching agents or
confined builds. Apple marks this tool as deprecated. If the probe fails, these
operations stay disabled. Direct and SSH-forwarded browser access use the sandbox
on the daemon host.

For managed CMake verification, install CMake, Ninja and ccache in the default
Homebrew prefix (`/opt/homebrew` on Apple Silicon or `/usr/local` on Intel).
The LLVM plan also expects `ld.lld`. Individual build recipes can use the tools
available on the daemon's PATH. Automatic verification has no network access,
so install dependencies beforehand.

### Linux Desktop Prerequisites

Install the [Tauri v2 system prerequisites](https://v2.tauri.app/start/prerequisites/)
and `cargo-tauri`. On Linux, `src-tauri` links against:

- `webkit2gtk-4.1`
- `gtk+-3.0`
- `libsoup-3.0`
- `javascriptcoregtk-4.1`
- `ayatana-appindicator3-0.1`
- `librsvg-2.0`
- `openssl`

### Run in Desktop Development Mode

```sh
cd src-tauri && cargo tauri dev
```

In development mode, `cargo tauri dev` starts Vite HMR and aligns the spawned
daemon with `CORANTO_API_TARGET` (`127.0.0.1:3737` by default).

### Package for Linux x86_64

Run **Linux packages** in GitHub Actions for a rehearsal on Ubuntu 24.04.
The workflow uploads a seven-day artifact with Debian, RPM and AppImage desktop
packages, a standalone server archive and SHA-256 checksums. Packaging changes
also run this job on pull requests. Neither path creates a release.

A successful run on `main` seeds the Rust release dependency cache for both the
sidecars and the desktop shell. PR builds can restore it. Run **Linux packages**
on `main` to warm a cold cache. Each run builds and checks fresh installers.

For a local build, use a clean checkout with Rust, Node.js 22, pnpm, Python 3.11+
and the Linux dependencies listed in `.github/workflows/linux-packages.yml`.

```sh
pnpm --dir frontend install --frozen-lockfile
src-tauri/scripts/prepare-sidecars.sh
(cd src-tauri && npm exec --yes --package=@tauri-apps/cli@2.13.1 -- tauri build --ci --bundles deb,rpm,appimage -- --locked)
python3 .github/scripts/linux_release.py --stage target/release-assets
.github/scripts/check_linux_packages.sh target/release-assets
```

### Publish a stable release

Open a PR from `release/vX.Y.Z` to `main` titled `chore: prepare vX.Y.Z release`.
Align the workspace, desktop, Tauri and frontend versions and include the user-facing
changes in `docs/release/releasenote-vX.Y.Z.md`. Merging this PR authorizes publication.

The release PR starts CI and a packaging rehearsal. After review and merge, the
workflow rebuilds the exact merged revision. It checks for the merge when CI finishes
and when release notes land on `main`. A scheduled check every ten minutes covers
delayed approvals and missed events. No manual workflow dispatch is required.

Once package checks pass, the workflow creates a public, stable release with the
English notes as its body. The release page is visible while assets upload. The
workflow retries missing downloads and marks the release as Latest only after all
remote SHA-256 digests match. Downloads include the notes and matching translations
such as `releasenote-vX.Y.Z-zh.md`. Existing tags and drafts are never reused.
Keep release immutability disabled because GitHub must accept uploads after publication.

At runtime, the desktop shell resolves `corantod` from `CORANTO_DAEMON_BIN`,
a sibling `corantod` or `corantod-<target>` sidecar, or `PATH`. It resolves
static assets from `CORANTO_STATIC_DIR`, `<resource_dir>/dist`, or
`frontend/dist`.

### Software updates

Open **Settings → General → Software updates**. By default the UI checks the latest
stable GitHub release on startup and every six hours while connected. The daemon
shares a six-hour cache across clients and keeps the last result on network errors.
Manual checks bypass the cache and show skipped versions again. Browser and SSH
clients report the daemon version and link to the release for manual upgrades.

On Linux x86_64, packaged desktop builds offer **Download update** and then
**Install and restart**. Save workbench files, finish jobs and close terminals first.
Coranto snapshots the SQLite database beside the original as
`*.before-update.sqlite`. The updater verifies the Ed25519 signature over
`SHA256SUMS` and the SHA-256 digest for the exact version and package format.
Unsigned releases cannot be installed through this flow. Versions without the
updater require a one-time manual upgrade.

AppImages and installations unpacked under `~/.local/opt/coranto-*/usr` use an
atomic exchange on the same filesystem. The previous file or tree is retained
beside the installation under `.coranto-previous-*` for manual recovery. Stop
Coranto before restoring it. DEB and RPM updates require authorization through
`pkexec` and the system package manager (APT or DNF). Other layouts use manual
upgrades. Incomplete downloads can resume during the same process lifetime.

Maintainers must configure the repository Actions secret `CORANTO_UPDATE_SIGNING_KEY`
with the Ed25519 private key in PEM format. Only the raw public key in hexadecimal
belongs in `src-tauri/update-key.hex`. The publish job checks the key pair and all
assets before signing. Keep the private key out of source control, artifacts and logs.
Changing the embedded public key requires a transition release trusted by existing
installations or a manual upgrade.

## Access-Mode Parity Summary

| Capability | Local Browser | SSH Port-Forward | Tauri v2 Desktop |
| --- | --- | --- | --- |
| Static UI & `/api/v1/*` + `/api/v1/ws` | Served by `corantod` | Served by remote `corantod` over SSH | Served by spawned `corantod` |
| Loopback-only default bind | `127.0.0.1:3737` | Remote loopback + local tunnel | `127.0.0.1:0` (ephemeral) |
| Automatic same-origin session (default loopback) | Yes | Yes | Yes |
| Optional bootstrap secret (`AuthGate`) | Via `--require-bootstrap-secret` or `--bootstrap-secret` | Same | Supported via private `0600` secret file |
| `Host` / `Origin` + `HttpOnly; SameSite=Strict` cookie + `X-Coranto-Csrf` | Yes | Yes | Yes |
| WebSocket session expiry (`1008`) | Yes | Yes | Yes |
| Sandboxed agents & worktrees | Local host | Remote host | Local host |
