<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/brand/svg/coranto-logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="design/brand/svg/coranto-logo-light.svg" />
    <img alt="Coranto" src="design/brand/svg/coranto-logo-light.svg" height="56" />
  </picture>
</p>

# Coranto

[简体中文](README-zh.md) | [PRD (中文)](docs/PRD-zh.md) | [Contributor Guidelines](AGENTS.md)

**Coranto** is a local-first, multi-protocol open-source review and development
workbench (**Rust** local daemon `corantod` + **React/TypeScript** frontend +
**Tauri v2** thin shell / browser direct-connect dual mode). It unifies
**Mailing List patch series** (`lore.kernel.org` / `lei` / `b4` /
`git send-email`) and **GitHub PRs** in one keyboard-driven desktop workspace
with isolated `git worktree` verification and locally authenticated Coding Agent
orchestration.

> **Status:** M0 interactive prototype and PRD v1.0 are finalized. Next up is M1
> (`corantod` Rust daemon foundation, SQLite WAL/FTS5 store, `lei`/`b4`/`gh`
> read-only ingestion, and React Diff/margin-discussion migration).

## Highlights

- **Unified Multi-Protocol Inbox**: Manage Mailing List subscriptions (`lei`)
  and GitHub PRs side by side in an Arc + GitButler hybrid shell with full
  keyboard navigation (`j/k`, `[/]`, `1–4`, `r`, `⌘K`/`/`, `?`, `Esc`).
- **Reading Layer Separated from Protocol Delivery**:
  - **Mailing List mode**: Generates 72-column plain-text inline-quoted (`>`)
    replies with accurate `Subject: Re:`, `In-Reply-To`, `To`, and `Cc`,
    context trimming (`[...]`), `b4 trailers -u`, `b4 prep` commit reordering,
    `get_maintainer.pl`, `checkpatch.pl --strict`, and pre-send dry-run checks.
  - **GitHub PR mode**: Composes batched PR reviews (`Comment` / `Approve` /
    `Request changes`) with a top-level summary and per-`file:line` threads.
- **High-Signal Diff & Threaded Margin Discussions**: Lightweight custom Diff
  engine (`@tanstack/react-virtual` + `Shiki` + SVG Overlay) with Unified /
  Split / `git range-diff` views, collapsible file tree with `Viewed` tracking,
  and same-line multi-person community threads + AI Shadow Reviews unified into
  non-crossing SVG-connected right-margin cards.
- **Isolated Worktree Verification & Embedded Terminal**: Detached
  `git worktree` checkouts per item, dual build verification entry points
  (inline summary strip + step-by-step build pipeline), and an embedded
  worktree terminal (`portable-pty` + `xterm.js`) for QEMU / Lit / Twister
  debugging.
- **Shared ACP Provider & Ensemble Consensus**: Drives locally installed Coding
  Agent CLIs (`Codex`, `OMP`, `AGY`, etc.) via a shared ACP Client + local
  Coranto MCP Server, with concurrent Ensemble fan-out separating high-confidence
  consensus from real divergence.
- **Defense-in-Depth Community Guardrails**: Linux `bwrap`/Landlock write
  confinement, stripped `GH_TOKEN`/`SSH_AUTH_SOCK`/`GPG_AGENT_INFO`/SMTP
  credentials, ACP permission interception, `Signed-off-by` / unverified
  `Tested-by` hard blocks, single-use SHA-256-bound human `approval_token` for
  outbound sends, and a full SQLite `audit_log`.

## Architecture & Tech Stack

- **Local Daemon (`corantod`)**: Rust (`tokio`, `axum`, `sqlx` SQLite WAL +
  FTS5, `portable-pty`, `mail-parser`, `ts-rs`)
- **Access Modes**: Static frontend + HTTP/WebSocket API hosted by `corantod`,
  supporting both **Tauri v2 thin-shell desktop** and **browser direct-connect**
  (including SSH port-forwarded remote build machines)
- **Frontend**: React 19, TypeScript, Vite, Tailwind CSS v4, Zustand,
  `@tanstack/react-query`, `cmdk`, `xterm.js`, `@tanstack/react-virtual`, Shiki
- **External Toolchain**: System `git`, `lei`, `b4`, `git send-email`, and `gh`

## Repository Layout

```text
coranto/
├── AGENTS.md                  # Engineering & contributor guidelines
├── README.md                  # Project overview (English)
├── README-zh.md               # Project overview (Simplified Chinese)
├── docs/
│   └── PRD-zh.md              # Product Requirements & Architecture Doc (v1.0)
└── design/
    └── prototype/
        ├── index.html         # Self-contained M0 interactive HTML prototype
        └── README.md          # Prototype feature guide
```

## Preview the M0 Interactive Prototype

Open `design/prototype/index.html` directly in any modern browser, or serve the
repository locally:

```bash
python3 -m http.server 8080
```

Then visit `http://localhost:8080/design/prototype/` to explore the Mailing List
/ GitHub PR inbox, Diff & threaded margin discussions, protocol-accurate reply
composer, author iteration checklist, build pipeline, and embedded Worktree
terminal.

## License

Licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
