# Coranto Documentation

Coranto is a local-first workbench for reviewing **GitHub pull requests** and
**mailing list patch series** on your own machine. The local Rust daemon
(`corantod`) manages repositories, isolated Git worktrees, sandboxed builds,
local coding agents, and outbound delivery, while serving the same web UI to
local browsers, SSH-forwarded browsers, and the Tauri v2 desktop app.

> **UI language note:** The web interface is currently in Simplified Chinese.
> Where these guides refer to UI labels, both the English meaning and the
> current UI label are shown—for example, **Settings → Repositories**
> (设置 → 仓库接入).

## User Guides

- **[Getting Started](getting-started.md)** — Prerequisites, building from
  source, launching `corantod`, and connecting your first GitHub repository or
  mailing list.
- **[Review Workflows](workflows.md)** — Unified inbox, search and filters,
  the four-tab review workspace (Discussion, Changes, Reply, Build), isolated
  worktrees, trial merges, and keyboard shortcuts.
- **[Coding Agents & Ensemble](ai-agents.md)** — Setting up local ACP
  providers (`codex`, `omp`, `agy`, or `--generic-acp-bin`), asking an agent
  to inspect or reproduce changes, running Multi-Agent Ensemble reviews, and
  iterating on reviewer feedback.
- **[Deployment & Access Modes](deployment.md)** — Running Coranto in a local
  browser, over SSH port forwarding on a remote build machine, or as a Tauri v2
  desktop app, plus access-mode parity and desktop packaging notes.
- **[Configuration & Data](configuration.md)** — Complete `corantod` CLI flags
  and `CORANTO_*` environment variables, storage paths, managed repository
  caches, backups, and structured logging.
- **[Security & Safeguards](security.md)** — Loopback authentication and CSRF
  protection, macOS Seatbelt and Linux `bwrap`/Landlock sandboxing, credential stripping, and the
  outbound confirmation and audit safeguards.
- **[Troubleshooting](troubleshooting.md)** — Fixes for common setup issues
  with CLI `PATH` detection, Codex/ACP adapters, sandbox failures, SSH
  forwarding, and collecting redacted diagnostic bundles.

## Project & Contributor References

- **[Project Overview (English)](../README.md)** · **[中文说明](../README-zh.md)**
- **[Contributor Guidelines](../AGENTS.md)** — Architecture constraints,
  testing expectations, and commit conventions.
- **[Frozen M0 Prototype](../design/prototype/README.md)** — Reference layout
  and interaction prototype.
- **[Archived Design Notes](archive/)** — Historical product specifications
  and design studies kept for reference.
