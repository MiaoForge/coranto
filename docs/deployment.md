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

### Build a Packaged Desktop Bundle

Pre-built `.deb`, `.AppImage`, `.dmg`, and `.msi` installers are not yet
published in this repository. To package locally on your target OS:

```sh
# 1. Build target-triple sidecar binaries into src-tauri/binaries/
#    (corantod, coranto-mcp-stdio, and on Linux coranto-landlock-exec)
src-tauri/scripts/prepare-sidecars.sh

# 2. Build the frontend bundle and desktop installer
pnpm --dir frontend build
cd src-tauri && cargo tauri build
```

At runtime, the desktop shell resolves `corantod` from `CORANTO_DAEMON_BIN`,
a sibling `corantod` or `corantod-<target>` sidecar, or `PATH`. It resolves
static assets from `CORANTO_STATIC_DIR`, `<resource_dir>/dist`, or
`frontend/dist`.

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
