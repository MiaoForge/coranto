# Coranto Access-Mode Parity Matrix

Coranto serves the exact same React 19 UI, HTTP API (`/api/v1/*`), and WebSocket
event stream (`/api/v1/ws`) from `corantod` across all three supported access
modes. Business logic, SQLite WAL/FTS5 state, CLI orchestration (`git`, `lei`,
`b4`, `gh`), sandbox enforcement, and approval guardrails remain exclusively in
`corantod`; `src-tauri/` is strictly a thin desktop shell.

## Access Modes

1. **Tauri v2 desktop app (`coranto-desktop`)** — spawns a local `corantod`
   process on an ephemeral loopback address (`127.0.0.1:0`), waits for
   `/api/v1/health`, navigates the WebView to `http://127.0.0.1:<port>/`, and
   tears down the child process group on exit.
2. **Direct local browser** — user runs `corantod` bound to
   `http://127.0.0.1:3737` (or configured loopback port) and opens that URL in
   a local browser.
3. **SSH port-forwarded remote browser** — user runs `corantod` on a remote
   build machine bound to loopback and forwards locally via
   `ssh -L 13737:127.0.0.1:3737 <host>`, opening `http://127.0.0.1:13737` or
   `http://localhost:13737`.

## Capability & Security Parity

| Capability | Tauri v2 Desktop | Direct Local Browser | SSH Port-Forward Browser | Verification Source |
| --- | --- | --- | --- | --- |
| Static SPA hosting (`--static-dir`) | Served by spawned `corantod` from bundled `<resource_dir>/dist` (with `CORANTO_STATIC_DIR` & dev checkout fallbacks) | Served by `corantod` | Served by remote `corantod` over tunnel | `crates/corantod/src/server.rs`, `src-tauri/tauri.conf.json`, `src-tauri/src/lib.rs` |
| Relative API base (`/api/v1/...`, `same-origin`) | Yes | Yes | Yes | `frontend/src/api/client.ts` |
| WebSocket URL derivation (`window.location` host/scheme) | Yes (`ws://127.0.0.1:<port>/api/v1/ws`) | Yes (`ws://127.0.0.1:<port>/api/v1/ws`) | Yes (`ws://localhost:<local_port>/api/v1/ws`) | `frontend/src/api/ws.ts` |
| Loopback-only bind default | Yes (`127.0.0.1:0`, non-loopback refused) | Yes (`127.0.0.1:3737`, opt-in required) | Yes (remote loopback, forwarded via SSH) | `src-tauri/tests/daemon_lifecycle.rs`, `crates/corantod/src/config.rs` |
| `Host` header validation (`127.0.0.1`, `localhost`, `[::1]`) | Yes | Yes | Yes | `crates/corantod/src/security.rs` |
| `Origin` matches `Host` + effective port (cookie port isolation) | Yes (navigates to `http://127.0.0.1:<port>/`) | Yes | Yes (matches forwarded local port) | `crates/corantod/src/security.rs` |
| `--trusted-origin` allowlisting | Passes `tauri://localhost` and `http://tauri.localhost` | Empty by default | Empty by default (tunnel preserves matching `Host`/`Origin`) | `src-tauri/tests/daemon_lifecycle.rs`, `crates/corantod/src/security.rs` |
| Session bootstrap & optional secret | Automatic same-origin `POST /api/v1/auth/session` (no secret required on default loopback); falls back to `AuthGate` only when `--require-bootstrap-secret`, `--bootstrap-secret`, or `--allow-non-loopback` is set | Same automatic same-origin session; `0600` secret file written only when explicitly configured or required without `--bootstrap-secret` | Same as direct local browser over forwarded loopback HTTP | `crates/corantod/src/server.rs`, `crates/corantod/src/main.rs`, `frontend/src/App.tsx` |
| Bootstrap secret file (`0700` dir, `0600` file, never logged) | Passed via `--bootstrap-secret-file` in private `0700` dir (kept compatible while WebView auto-connects) | Written only when `--bootstrap-secret-file` is passed or secret mode is enabled without `--bootstrap-secret` | Same as direct local browser | `src-tauri/src/daemon.rs`, `crates/corantod/src/secret_file.rs` |
| Session cookie (`HttpOnly; SameSite=Strict`, no `Secure`) | Yes (plain loopback HTTP) | Yes (plain loopback HTTP) | Yes (plain forwarded loopback HTTP) | `crates/corantod/src/session.rs` |
| In-memory CSRF header (`X-Coranto-Csrf`) on mutations | Yes | Yes | Yes | `frontend/src/api/client.ts` |
| WebSocket session expiry enforcement (close code `1008`) | Yes | Yes | Yes | `crates/corantod/src/ws.rs`, `frontend/src/api/ws.ts` |
| Login-shell `PATH` & CLI readiness (`git`, `lei`, `b4`, `gh`) | Probed with scrubbed secret env & marker framing | Inherited from user's shell | Inherited from remote shell | `src-tauri/tests/daemon_lifecycle.rs` |
| Child process-group teardown (`SIGTERM` -> grace -> `SIGKILL`) | Guaranteed on window destroy, app exit, and `Drop` | Handled by terminal `SIGINT`/`SIGTERM` | Handled by remote `corantod` signal handler | `src-tauri/tests/daemon_lifecycle.rs`, `crates/corantod/src/main.rs` |
| Least-privilege desktop permissions | `capabilities/default.json` (`core:default` only; no fs/shell/http plugins) | Browser sandbox | Browser sandbox | `src-tauri/capabilities/default.json` |
| Build/packaging workspace isolation | Standalone `src-tauri/Cargo.toml` workspace (keeps main CI free of WebKitGTK deps) | Root Cargo workspace + `frontend/` | Root Cargo workspace + `frontend/` | `Cargo.toml`, `src-tauri/Cargo.toml`, `.github/workflows/ci.yml` |

## Host & Packaging Notes

- **Linux system libraries**: `src-tauri` links against `webkit2gtk-4.1`,
  `gtk+-3.0`, `libsoup-3.0`, `javascriptcoregtk-4.1`,
  `ayatana-appindicator3-0.1`, `librsvg-2.0`, and `openssl`.
- **Workspace separation**: Keeping `src-tauri/` as a standalone Cargo workspace
  ensures the primary `Build, Test & Lint` CI job on `ubuntu-latest` stays green
  without requiring GTK/WebKitGTK dev headers, while the dedicated `tauri-shell`
  CI job verifies formatting, Clippy, and offline tests for `src-tauri/`.
- **Bundled frontend resources**: `src-tauri/tauri.conf.json` maps
  `bundle.resources` (`{ "../frontend/dist": "dist" }`) so packaged desktop
  builds include `<resource_dir>/dist/index.html` and do not depend on the
  launch working directory. At runtime, `resolve_static_dir_from` checks
  `CORANTO_STATIC_DIR` (if non-empty), `<resource_dir>/dist`,
  `<cwd>/frontend/dist`, and `<cwd>/../frontend/dist` (for running from
  `src-tauri/`).
- **Development vs packaged runs**:
  - `cargo tauri dev` runs `beforeDevCommand`
    (`pnpm --dir ../frontend build && pnpm --dir ../frontend dev`) so
    `../frontend/dist/index.html` exists before `corantod` starts; the Tauri
    WebView CSP permits loopback HTTP/WS on `127.0.0.1`, `localhost`, and
    `[::1]`.
  - When running plain `cargo check`/`clippy`/`test` inside `src-tauri/` in a
    fresh checkout where `frontend/dist` has not been built yet (and
    `custom-protocol` is off), `src-tauri/build.rs` temporarily clears
    `bundle.resources` via `TAURI_CONFIG` while emitting
    `cargo:rerun-if-changed=../frontend/dist`. Packaged builds
    (`custom-protocol` enabled by `cargo tauri build`) always require and bundle
    `../frontend/dist`.
- **Packaging command**: Once `cargo-tauri` (`tauri-cli`) and `pnpm` are
  installed, build the desktop bundle with:

  ```bash
  cargo build --release -p corantod
  cd src-tauri && cargo tauri build
  ```

  Copy or package the built `corantod` binary alongside the desktop executable
  (or set `CORANTO_DAEMON_BIN`) so `resolve_corantod_bin` finds it without
  depending on `PATH`.

## Known Gaps (Offline Verification Scope)

- Real `cargo tauri build` installer artifacts (`.deb` / `.AppImage` / `.dmg` /
  `.msi`) were not produced in this environment because `cargo-tauri` is not
  installed and macOS/Windows targets require their native runners.
- On default loopback launches (Tauri desktop, direct local browser, and SSH
  port-forward browser), users enter the workspace immediately without pasting a
  bootstrap secret; strict `Host`/`Origin` validation, `HttpOnly; SameSite=Strict`
  cookies, `X-Coranto-Csrf` headers, and WebSocket `1008` expiry enforcement
  remain active. When `--allow-non-loopback`, `--bootstrap-secret`, or
  `--require-bootstrap-secret` is enabled, `corantod` rejects secretless session
  requests with `401` and the UI falls back to `AuthGate`.
