<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/brand/svg/coranto-logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="design/brand/svg/coranto-logo-light.svg" />
    <img alt="Coranto" src="design/brand/svg/coranto-logo-light.svg" height="56" />
  </picture>
</p>

# Coranto

[简体中文](README-zh.md) | [PRD (中文)](docs/PRD-zh.md) | [Access-Mode Parity](docs/parity-matrix.md) | [Contributor Guidelines](AGENTS.md)

**Coranto** is a local-first, multi-protocol open-source review and development
workbench (**Rust** local daemon `corantod` + **React 19 / TypeScript**
frontend + **Tauri v2** thin desktop shell / browser direct-connect dual mode).
It unifies **Mailing List patch series** (`lore.kernel.org` / `lei` / `b4` /
`git send-email`) and **GitHub PRs** in one keyboard-driven workspace with
isolated `git worktree` verification and locally authenticated Coding Agent
orchestration.

> **Status:** The core workbench is implemented and usable today across
> **browser direct-connect**, **SSH port forwarding**, and the **Tauri v2
> desktop shell (`coranto-desktop`)**. External workflows depend on your local
> environment (system CLIs, local ACP agent binaries, and Linux
> `bwrap`/Landlock write confinement for sandboxed agent/author/build runs).
> See [Prerequisites](#prerequisites) and [Current Limitations](#current-limitations)
> below.

## Available Workflows

### 1. Unified Dual-Protocol Inbox & Onboarding

- **Automatic GitHub PR queues**: Populates `Authored` and `To review` queues
  from configured GitHub repositories using local `--github-login` identity
  detection (with per-item role overrides).
- **Rich inbox triage**: Qualifier search, sorting (`updated`, `created`,
  `diff_size`, `title`), structured filters (`draft`, `conflict`, `checks`,
  review state, label), built-in and custom saved views, and per-row status
  metadata backed by SQLite WAL + FTS5 persistence (13 forward migrations).
- **Repository & mailing list onboarding**: Search GitHub repositories, inspect
  local Git checkouts for upstream/fork resolution, opt into discovered mailing
  lists, and ingest threads/series via `lei` and `b4`.

### 2. Review Workspace (4 Tabs: Discussion · Changes · Reply · Build)

- **Discussion**: Threaded community and review conversations with `file:line`
  deep links into the Diff view and an **Author Feedback Checklist** for
  tracking reviewer requests across revisions.
- **Changes**: Virtualized Diff viewer (`@tanstack/react-virtual`) with
  Unified, Split, and `git range-diff` views, batched Shiki syntax
  highlighting, custom file ordering, per-file `Viewed` tracking, non-crossing
  right-margin cards with SVG Bezier connectors, and reversible AI suggestion
  adoption.
- **Reply**: Protocol-split composer tailored to each workflow:
  - **Mailing List**: Single 72-column plain-text replies with editable inline
    `>` quotes, `[...]` context trimming, `Re:` / `In-Reply-To` / `To` / `Cc`
    alignment, local Git identity trailers, daemon-verified `Tested-by:`, and
    `SeriesPrepModal` (`scripts/checkpatch.pl --strict`,
    `scripts/get_maintainer.pl`, cover letter editor, and commit reordering).
  - **GitHub PR**: Batched PR reviews (`Comment` / `Approve` /
    `Request changes`) with stale-HEAD detection and inline comment migration.
  - **Draft translation**: Non-destructive AI translation suggestions that
    preserve your draft until explicitly applied and strip forbidden trailers.
- **Build**: Isolated detached worktrees (`~/.coranto/wt/<repo>/<item-id>/`),
  multi-step build/verification recipes with streaming logs, an embedded
  interactive PTY terminal (`portable-pty` + `xterm.js`), and worktree disk
  usage summary with per-worktree cleanup.

### 3. Outbound Safeguards & Delivery

- **Pre-send dry-run & Gate 3 confirmation**: Every outbound email, patch
  series, or GitHub PR review runs pre-send validation and opens a human
  confirmation modal (`OutboundConfirmModal`) that issues a single-use,
  SHA-256-bound `approval_token` locked to the exact payload.
- **Mailing List & PR delivery**: Sends single replies and ordered patch series
  via `git send-email` or `b4 send`, supports post-restart partial-failure
  resume for `git send-email` series deliveries, and submits batched GitHub PR
  reviews via `gh`.
- **Persisted history**: Delivery and PR review submission history persists in
  SQLite across daemon restarts (`OutboundHistorySection`).

### 4. Local Sandboxed AI Agents & Ensemble Adjudication

- **Concurrent ACP provider discovery**: Detects locally installed `codex`,
  `omp`, `agy`, and optional configurable `generic_acp`
  (`--generic-acp-bin`) binaries over stdio JSON-RPC 2.0. For Codex, sign in
  with `codex login` and install the App Server adapter with
  `npm install -g @agentclientprotocol/codex-acp`. Both `codex` and `codex-acp`
  must be on the daemon's PATH. Check with `codex login status` and
  `codex-acp --version`. Completed turns are stored in SQLite by item and
  revision. Follow-ups resume the provider session when available and otherwise
  replay bounded conversation history.
- **Sandboxed agent sessions**: Runs individual coding-agent sessions inside
  detached worktrees with bounded mounted contexts and stripped credential
  environment variables (`GH_TOKEN`, `SSH_AUTH_SOCK`, `GPG_AGENT_INFO`, SMTP
  settings).
- **Multi-Agent Ensemble**: Fans out across multiple local providers, collects
  structured findings through Coranto MCP (`coranto-mcp-stdio`), clusters
  findings by `(file, hunk, ±3 lines)`, distinguishes consensus from
  disagreement, and discloses partial/truncated diffs.
- **Author iteration loop & Gates 1–4**: Iterates on selected feedback items
  with fail-closed OS sandbox enforcement (refuses to run when no write
  confinement backend is available), ACP permission interception (Gate 1),
  trailer guards blocking agent-written `Signed-off-by:` and unverified
  `Tested-by:` (Gate 2), human `approval_token` confirmation (Gate 3), and
  redacted SQLite `audit_log` records (Gate 4).

### 5. Access Modes, Desktop App, Settings & Observability

- **Unified access modes**: `corantod` serves the static SPA, `/api/v1/*` HTTP
  API, and `/api/v1/ws` event stream identically for direct local browsers, SSH
  port-forwarded browsers, and the Tauri v2 desktop app (see
  [docs/parity-matrix.md](docs/parity-matrix.md)).
- **Loopback security**: Default loopback binds use automatic same-origin
  session creation with strict `Host`/`Origin` checks,
  `HttpOnly; SameSite=Strict` cookies, `X-Coranto-Csrf` headers, and WebSocket
  expiry (`1008`). Passing `--bootstrap-secret`, `--require-bootstrap-secret`,
  or `--allow-non-loopback` requires a bootstrap token via `AuthGate`.
- **Tauri v2 thin shell (`coranto-desktop`)**: Manages the `corantod` child
  process lifecycle (readiness via `--ready-file`, login-shell `PATH` probing,
  process-group teardown) and bundles `corantod`, `coranto-mcp-stdio`, and (on
  Linux) `coranto-landlock-exec`.
- **Settings & observability**: Includes six sections (`Repositories`,
  `Subscriptions`, `Data & Backup` JSON export via `GET /api/v1/export` with
  secrets redacted, `Logs & Diagnostics` live viewer & redacted diagnostic
  bundle export via `GET /api/v1/logs` and `GET /api/v1/logs/export`,
  read-only `Daemon & Environment` status, and `Shortcuts`). `corantod`,
  helper binaries, `coranto-desktop`, and the frontend emit unified structured
  logs with secret/header/body redaction and private rolling JSONL files under
  `~/.coranto/logs/` (configured via `--log-level`, `--log-format`,
  `--log-dir`, or `RUST_LOG`).

## Current Limitations

- **OS sandboxing**: Agent, author-iteration, and confined build runs require
  Linux `bwrap` or Landlock (`coranto-landlock-exec`). When unavailable,
  sandboxed execution fails closed.
- **Desktop installers**: Pre-built `.deb` / `.AppImage` / `.dmg` / `.msi`
  installers are not published in this repo; packaging requires `cargo-tauri`
  on the target OS and GTK/WebKit2GTK development libraries on Linux.
- **Settings placeholders**: Editing CLI/provider paths, identity/trailer
  policies, and sandbox settings from the UI is not yet wired; configure them
  via `corantod` CLI flags or environment variables.

## Prerequisites

| Requirement | Needed For | Notes |
| --- | --- | --- |
| Rust >= 1.88 (`cargo`, `rustfmt`, `clippy`) | Building `corantod`, workspace crates, and tests | `Cargo.toml` workspace MSRV |
| Node.js 22+ & `pnpm` 10 | Frontend dev, tests, and static build | `frontend/package.json` |
| `git` | Context expansion, `range-diff`, detached worktrees | Required for most workflows |
| `gh` (authenticated) | GitHub PR sync, repo search, batched PR review submission | Optional if using Mailing Lists only |
| `lei`, `b4`, `git send-email` | Mailing List ingestion, `b4 trailers`, `b4 send`, mail/series sending | Optional if using GitHub PRs only |
| Linux `bwrap` or Landlock | Sandboxed AI agents, author iteration, confined builds | Fails closed when unavailable |
| Local ACP CLIs (`codex`, `omp`, `agy`, or `--generic-acp-bin`) | Individual agent sessions, draft translation, Ensemble | Must be installed & signed in locally |
| GTK 3 / WebKit2GTK 4.1 + `cargo-tauri` | Building/running `src-tauri/` desktop shell on Linux | See [docs/parity-matrix.md](docs/parity-matrix.md) |

## Architecture & Tech Stack

- **Local Daemon (`corantod`)**: Rust (`tokio`, `axum`, `sqlx` SQLite WAL +
  FTS5, `portable-pty`, `mail-parser`, `clap`, `tracing`, `ts-rs`)
- **Desktop Shell (`coranto-desktop`)**: Standalone Tauri v2 workspace in
  `src-tauri/` (`capabilities/default.json` grants `core:default` only)
- **Frontend**: React 19, TypeScript, Vite 6, Tailwind CSS v4, Zustand,
  `@tanstack/react-query`, `@tanstack/react-virtual`, Shiki 4, `cmdk`,
  `@xterm/xterm`
- **External Toolchain**: System `git`, `lei`, `b4`, `git send-email`, and `gh`

## Quick Start

### 1. Build & Run in Browser Direct-Connect Mode

```bash
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
cargo run -p corantod -- --static-dir frontend/dist
```

Open `http://127.0.0.1:3737` in your browser. Common `corantod` flags (each also
has a `CORANTO_*` env var):

- `--bind <addr>` (`CORANTO_BIND`, default `127.0.0.1:3737`)
- `--db-path <path>` (`CORANTO_DB_PATH`, default `~/.coranto/coranto.db`)
- `--worktree-root <path>` (`CORANTO_WORKTREE_ROOT`, default `~/.coranto/wt`)
- `--github-login <login>` (`CORANTO_GITHUB_LOGINS`, comma-separated)
- `--mail-address <addr>` (`CORANTO_MAIL_ADDRESSES`, comma-separated)
- `--generic-acp-bin <path>` (`CORANTO_GENERIC_ACP_BIN`)
- `--lei-bin` / `--b4-bin` / `--gh-bin` / `--git-bin`
- `--allow-non-loopback`, `--require-bootstrap-secret`, `--bootstrap-secret`,
  `--bootstrap-secret-file`, `--trusted-origin`, `--ready-file`
- `--wt-root` (`CORANTO_WT_ROOT`), `--pty-shell` (`CORANTO_PTY_SHELL`)
- `--log-level <level>` (`CORANTO_LOG_LEVEL` / `RUST_LOG`), `--log-format <text|json>` (`CORANTO_LOG_FORMAT`), `--log-dir <path>` (`CORANTO_LOG_DIR`, default `~/.coranto/logs`)

### 2. Frontend Development Mode (with HMR)

Start the daemon in one terminal and the Vite dev server in another (Vite
proxies `/api` and WebSockets to `CORANTO_API_TARGET`, defaulting to
`http://127.0.0.1:3737`):

```bash
cargo run -p corantod
pnpm --dir frontend dev
```

Open `http://127.0.0.1:5173`.

### 3. SSH Port-Forwarded Remote Machine

Run `corantod` bound to loopback on the remote build host, forward the port from
your local machine, and open the forwarded URL:

```bash
# On remote host
corantod --static-dir frontend/dist --bind 127.0.0.1:3737

# On local machine
ssh -L 13737:127.0.0.1:3737 <user>@<remote-host>
# Open http://127.0.0.1:13737 or http://localhost:13737
```

### 4. Tauri v2 Desktop App

On Linux, install the WebKit2GTK/GTK3 system headers listed in
[docs/parity-matrix.md](docs/parity-matrix.md) and `cargo-tauri`, then:

```bash
# Development (runs Vite HMR and spawns corantod automatically)
cd src-tauri && cargo tauri dev

# Packaged desktop bundle (builds sidecars into src-tauri/binaries/)
src-tauri/scripts/prepare-sidecars.sh
cd src-tauri && cargo tauri build
```

### 5. Verification & Tests

```bash
# Rust workspace (matches CI)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Frontend (matches CI)
pnpm --dir frontend typecheck
pnpm --dir frontend lint
pnpm --dir frontend test
pnpm --dir frontend build

# Tauri desktop shell (standalone workspace)
(cd src-tauri && cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings && cargo test)
```

### Preview the M0 Interactive Prototype

The frozen M0 HTML prototype remains available at
[design/prototype/index.html](design/prototype/index.html) (see
[design/prototype/README.md](design/prototype/README.md)). Open it directly or
run `python3 -m http.server 8080` and visit
`http://localhost:8080/design/prototype/`.

## Repository Layout

```text
coranto/
├── AGENTS.md                        # Engineering & contributor guidelines
├── Cargo.toml                       # Rust workspace (19 crates)
├── README.md                        # Project overview (English)
├── README-zh.md                     # Project overview (Simplified Chinese)
├── crates/
│   ├── coranto-core/                # Shared domain types, API DTOs, ts-rs exports
│   ├── coranto-cli/                 # Subprocess runner with timeouts & cleanup
│   ├── coranto-db/                  # SQLite WAL + FTS5 store & forward migrations
│   ├── coranto-mail/                # Mailing List CLI wrappers, parser & ingest
│   ├── coranto-github/              # GitHub CLI wrappers, models & PR ingest
│   ├── coranto-worktree/            # Detached git worktrees, leases & mbox apply
│   ├── coranto-pty/                 # Embedded interactive PTY sessions
│   ├── coranto-sandbox/             # Linux bwrap / Landlock + coranto-landlock-exec
│   ├── coranto-build/               # Build recipe execution & tree digest checks
│   ├── coranto-acp/                 # Shared ACP client, discovery & provider drivers
│   ├── coranto-mcp/                 # Coranto MCP bridge & coranto-mcp-stdio binary
│   ├── coranto-ensemble/            # Multi-agent fan-out, clustering & consensus
│   ├── coranto-author/              # Author feedback loop, guards & b4 trailers
│   ├── coranto-guardrail/           # Path/command/permission checks & audit redaction
│   ├── coranto-approval/            # Single-use SHA-256 approval tokens
│   ├── coranto-series/              # Series cover letter, reorder, checkpatch, maintainers
│   ├── coranto-outbound-github/     # GitHub PR review validation & submission
│   ├── coranto-outbound-mail/       # RFC 2822 formatting, b4 verify, send & resume
│   └── corantod/                    # HTTP/WebSocket daemon & orchestration layer
├── frontend/                        # React 19 + TypeScript + Vite SPA
│   ├── package.json                 # pnpm scripts (dev/typecheck/lint/test/build)
│   ├── vite.config.ts               # Vite proxy & Vitest configuration
│   └── src/
│       ├── api/                     # Same-origin API client, decoders & WS stream
│       ├── components/              # Workspace tabs, modals, Settings, terminal
│       ├── generated/               # ts-rs generated TypeScript contracts
│       ├── hooks/                   # Keyboard shortcuts hook
│       ├── store/                   # Zustand UI & margin state stores
│       ├── utils/                   # Diff/margin layout, Shiki, filters, reply logic
│       └── __tests__/               # Vitest component & integration tests
├── src-tauri/                       # Standalone Tauri v2 thin desktop shell
│   ├── Cargo.toml                   # coranto-desktop crate
│   ├── tauri.conf.json              # Bundle config & sidecar declarations
│   ├── tauri.linux.conf.json        # Adds coranto-landlock-exec sidecar on Linux
│   ├── capabilities/default.json    # Least-privilege permissions (core:default)
│   ├── scripts/prepare-sidecars.sh  # Builds target-triple sidecar binaries
│   ├── src/                         # Daemon launcher, login-shell PATH probe
│   └── tests/daemon_lifecycle.rs    # Offline daemon lifecycle & parity tests
├── design/
│   ├── brand/                       # Logos, marks, and app icon assets
│   └── prototype/                   # Frozen M0 interactive HTML prototype
└── docs/
    ├── PRD-zh.md                    # Product Requirements & Architecture Doc (v1.0)
    └── parity-matrix.md             # Desktop / browser / SSH parity matrix
```

## License

Licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
