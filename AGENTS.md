# Coranto Agent & Contributor Guidelines

Working guidelines for developing and maintaining **Coranto**, a local-first,
multi-protocol open-source review and development workbench (**Rust** local
daemon `corantod` + **React/TypeScript** frontend + **Tauri v2** thin shell /
browser direct-connect dual mode). Read [docs/PRD-zh.md](docs/PRD-zh.md) (and
reference [design/prototype/index.html](design/prototype/index.html) and
[design/prototype/README.md](design/prototype/README.md) for UI and interaction
behavior) before making structural, protocol, sandbox, schema, or product-level
changes. If a requirement conflicts with existing code or docs, surface the
conflict and ask rather than guessing.

## 1. Investigation & Change Scope

- Read the affected workspace files (`Cargo.toml`, `corantod` modules, SQLite
  migrations, `ts-rs` type exports, frontend `package.json`, stores, Diff /
  overlay components, Tauri config, and nearby tests) before editing. Separate
  verified facts from assumptions.
- Reproduce issues through real entry paths (raw RFC 5322 / mbox threads,
  `lei`/`b4`/`gh` fixtures, `corantod` HTTP/WebSocket APIs, `AcpClient`
  JSON-RPC message flows, isolated `git worktree` / `portable-pty` runs, or
  real browser/Tauri UI state transitions) instead of forcing impossible
  internal states. Only report or fix bugs reachable through actual usage or
  supported interfaces.
- Reuse shared `ts-rs`-exported domain types, protocol formatters, `AcpClient`
  / Coranto MCP schemas, guardrail/sandbox validators, and prototype visual
  tokens before introducing new helpers.
- Fix root causes rather than masking symptoms. Assess impact across both
  protocols (Mailing List vs. GitHub PR), both delivery modes (Tauri v2 shell
  vs. browser direct-connect / SSH-forwarded remote daemon), SQLite WAL/FTS5
  migrations, isolated worktree sandboxing and credential stripping, ACP
  permission/guardrail gates, and Diff/keyboard layout invariants.
- Keep edits minimal and cohesive. Split independent changes, avoid unrelated
  cleanup or speculative abstractions, and never weaken `bwrap`/Landlock
  confinement, credential stripping, ACP permission interception, trailer or
  signature checks, `approval_token` SHA-256 verification, or audit logging
  without a concrete justification.

## Code Review Rules

- Compare the same scenario on the PR base and head. Report only defects the
  change introduces or makes worse. If a defect already existed, explain what
  the change adds to its impact or which new inputs can trigger it.
- Establish reachability with a reproducer or a trace through real callers.
  Rare or deliberately crafted inputs count when they can enter through
  supported paths, such as malformed RFC 5322 headers/`In-Reply-To` chains,
  out-of-order `lei`/`b4` updates, patch paths attempting worktree escape, or
  malformed ACP JSON-RPC payloads. A test that bypasses production guards to
  force an impossible state does not justify a finding or a request for more
  coverage.
- Anchor each finding to the changed line responsible. Describe the trigger,
  affected protocol (Mailing List vs. GitHub PR) or access mode (Tauri vs.
  browser/remote), and observable consequence. Check the applicable safeguards
  before reporting. For example, verify that an outbound send actually bypasses
  the `approval_token` gate or credential stripping, or that a Mailing List
  reply leaks `@Author:` prefixes or breaks 72-column wrapping; `@mention` and
  batched `file:line` threads are expected in GitHub PR mode.

### Review conversations and follow-up

- Before posting findings, check existing review threads against the latest
  PR revision. An outdated diff alone does not prove that a defect is fixed.
- Resolve or reopen only threads started by Codex, and only when the available
  tools and permissions allow it. Leave the status of threads started by human
  reviewers or other bots unchanged.
- Resolve a Codex thread once you verify that the fix addresses the original
  trigger. If the same defect returns, reopen the original thread when possible.
- If the issue persists, reply in the existing thread with any new evidence.
  Avoid duplicate comments. If you cannot update a thread, do not claim that
  you resolved or reopened it.

## 2. Architecture & Core Invariants

Maintain explicit control-plane, protocol, sandbox, and UI boundaries:

- **Rust daemon (`corantod`) & dual-mode access**:
  - `corantod` (`tokio` + `axum` + `sqlx` SQLite + `portable-pty` +
    `mail-parser` + `ts-rs`) is the local control plane and single source of
    truth for state, CLI orchestration, worktree sandboxing, and outbound
    guardrails.
  - `corantod` hosts both the static frontend assets and the HTTP/WebSocket
    API so Coranto works identically in **Tauri v2 thin-shell desktop mode**
    and **browser direct-connect mode** (including SSH-forwarded remote build
    machines). Keep Tauri strictly a thin shell—never place business logic,
    protocol serialization, or security enforcement only in the frontend or
    Tauri layer.
  - Export shared backend/frontend contracts from Rust with `ts-rs` so `.d.ts`
    types stay strictly synchronized.
- **Strict separation of reading layer and protocol delivery layer**:
  - **Mailing List mode** (e.g., `linux-kernel`, `qemu`): constrain the reply
    workspace to `max-w-[1040px]` (~700px 72-column monospace editor with soft
    ruler + 340px inspector). Produce a single 72-column plain-text
    inline-quoted (`>`) email with accurate `Subject: Re:`, `In-Reply-To`,
    `To`, and `Cc`. Replying to a participant from the right-margin discussion
    card must target their `Message-ID` in `In-Reply-To` and update `To`
    accordingly, quoting their message with `>`—never inject `@Author:`
    prefixes or extra left-side Diff inline boxes. Preserve context trimming
    (`[...]`), Trailers lock protection, `b4 trailers -u`, `b4 prep` commit
    reordering, `get_maintainer.pl`, `checkpatch.pl --strict`, and pre-send
    dry-run checks.
  - **GitHub PR mode** (e.g., `llvm-project`, `zephyr`): render and submit
    batched PR reviews (`Comment` / `Approve` / `Request changes`) with a
    top-level summary and per-`file:line` review threads (retaining `@mention`).
- **External toolchain orchestration**:
  - Orchestrate system `git`, `lei`, `b4`, `git send-email`, and `gh` rather
    than reimplementing community protocols or introducing `libgit2` mutations
    that conflict with `b4` or `git worktree` locks. Always enforce explicit
    timeouts, structured stdout/stderr capture, and clean process-group
    cleanup.
- **Shared ACP Provider & Ensemble consensus engine**:
  - Drive locally installed, already-authenticated Coding Agent CLIs (`Codex`,
    `OMP`, `AGY`, etc.) through a shared **ACP (Agent Client Protocol) Client**
    (JSON-RPC over stdio) with thin per-driver adapters for protocol quirks,
    permission-mode mapping, and desktop login-shell `PATH`/auth probing. Do
    not resell tokens or rewrite agent loops.
  - Expose the lightweight local **Coranto MCP Server** (`emit_review_comment`,
    `report_build_result`) from `corantod` so heterogeneous agents return
    structured inline review annotations and build pipeline nodes reliably.
  - Keep **Ensemble (聚合 Agent)** orchestration resilient: concurrent fan-out
    with per-agent timeouts and partial degradation, spatial clustering by
    `(file, hunk, ±3 lines)`, structured consensus vs. divergence attribution
    (preserving real disagreements for human judgment), and downranking of
    sourceless style noise.
- **Defense-in-depth sandbox & four hard guardrail gates**:
  - **Isolated Worktree & OS-level sandbox**: check out every review item via
    `git worktree add --detach` under `~/.coranto/wt/<repo>/<item-id>/`. On
    Linux, confine agent write access to the active worktree and temp
    directories via `bwrap` (Bubblewrap) or Landlock, and physically strip
    `GH_TOKEN`, `SSH_AUTH_SOCK`, `GPG_AGENT_INFO`, and SMTP configuration /
    credentials from agent subprocess environments.
  - **Gate 1 — ACP permission callback interception**: allow read, build, and
    verification commands (e.g., QEMU / Lit / Twister) inside the active
    worktree; hard-reject any access outside the worktree boundary as well as
    `git send-email`, `git push`, or `git commit -S`.
  - **Gate 2 — Signature & trailer integrity**: hard-block any agent from
    writing `Signed-off-by:` or adding `Tested-by:` without a verified local
    build/test execution record.
  - **Gate 3 — Pre-send check & human `approval_token`**: every outbound send
    (email, patch series, or GitHub PR review) must present a one-time
    `approval_token` minted by explicit human confirmation in the UI and bound
    to the exact outbound payload SHA-256 hash.
  - **Gate 4 — End-to-end audit trail**: record all AI suggestions, ensemble
    votes, human edits, and outbound dry-run snapshots in SQLite `audit_log`.
- **SQLite persistence & migration integrity**:
  - Run SQLite in WAL mode with FTS5 full-text search via `sqlx`. Write
    explicit, tested forward migrations for every schema change—never drop or
    recreate user databases in release builds or lose drafts, viewed state, or
    audit history.
  - Execute multi-step mutations (thread sync, trailer collection, draft
    saves, audit writes) atomically inside database transactions.
- **Frontend UI, custom Diff engine & keyboard invariants**:
  - Preserve the restrained native-desktop aesthetic established in
    [design/prototype/index.html](design/prototype/index.html): warm white /
    light gray chrome, pure white high-contrast reading and code canvases, and `backdrop-filter` translucency strictly limited to transient
    overlays (`⌘K` command palette, publish/settings modals, bottom Coding
    Agent floating bar). Never add an overview Dashboard homepage, nested card
    boxes, flashy rainbow badges, or bottom-right corner clutter.
  - Maintain the Arc + GitButler hybrid shell: 46px permanent left icon rail +
    collapsible 248px queue drawer (2×2 pinned repo tiles + patch queue with
    Snooze / Mute / Archive and archived view) + main floating white canvas
    with fixed primary tab order **`讨论 · 改动 · 回信 · 构建`**.
  - Build the Diff and margin-discussion engine as a lightweight custom
    component (`@tanstack/react-virtual` + `Shiki` + SVG Overlay—not Monaco
    DiffEditor): single-column line numbers (light-red old line for deletions,
    new line for additions/context), strict deletions-before-additions Unified
    Diff order, Unified / Split / `git range-diff` modes, collapsible
    multi-file tree with per-file `Viewed` progress, and unified right-margin
    threaded floating cards connected by line-sorted, non-crossing SVG Bézier
    curves. Adopting an AI suggestion moves it out of the right margin into an
    editable inline draft (and remains reversible).
  - Preserve full keyboard navigation (`j/k`, `[/]`, `1–4`, `r`, `⌘K`/`/`,
    `?`, `Esc`) and dual build verification entry points (clickable inline
    verification summary strip + dedicated `构建` node pipeline with embedded
    `xterm.js` / `portable-pty` worktree terminal).

## 3. Code Style, Dependencies & Documentation

- **Rust (`corantod`)**: write idiomatic, strict Rust with typed errors and
  explicit `Result` propagation. Avoid `.unwrap()` / `.expect()` on runtime,
  IPC, subprocess, network, or user inputs in production code; ensure async
  tasks and child process groups are cleaned up on cancellation or shutdown.
- **Frontend (`React` / `TypeScript`)**: use strict TypeScript (`strict: true`,
  avoid `any` and unchecked casts), React 19 + Vite + Tailwind CSS v4,
  `Zustand` for local UI state, `@tanstack/react-query` for daemon state,
  `cmdk` for the command palette, `xterm.js` for the embedded terminal, and
  `@tanstack/react-virtual` + `Shiki` for Diff rendering.
- **Stack discipline**: stick to the finalized architecture in
  [docs/PRD-zh.md](docs/PRD-zh.md). Do not introduce rejected or redundant
  stacks (Electron, Monaco DiffEditor, `libgit2` for worktree/`b4`-conflicting
  writes, cloud relay backends, or custom LLM agent loops) without explicit
  user approval.
- Keep code and documentation clean and readable. Wrap Markdown prose
  comfortably (~80–100 columns) without breaking URLs, tables, or indivisible
  literals. Do not reformat unrelated files.
- Comments explain non-obvious invariants (RFC 5322 threading edge cases,
  `bwrap`/Landlock mount boundaries, PTY/process-group teardown, SVG
  non-crossing connector layout) rather than restating code.
- Documentation layout and language:
  - Write user-facing root documentation (`README.md`, release notes at
    `docs/release/releasenote-<tag>.md`) in English by default.
  - Use a `-zh` filename suffix for Simplified Chinese documents (for example,
    `README-zh.md`, `docs/PRD-zh.md`, `docs/ARCHITECTURE-zh.md`).
  - Keep active specs in `docs/` (such as [docs/PRD-zh.md](docs/PRD-zh.md)),
    frozen UI prototype and design references in `design/` (such as
    [design/prototype/index.html](design/prototype/index.html)), and superseded
    drafts in `docs/archive/`.

## 4. Testing & Pre-Commit Verification

- New features and bug fixes require focused regression tests. For bugs, verify
  the test fails before the fix and passes afterward when practical (otherwise
  note the limitation).
- Assert meaningful observable behavior:
  - Mailing List 72-column wrapping, `In-Reply-To`/`To`/`Cc` resolution,
    `[...]` context trimming, and GitHub PR batched review serialization.
  - Worktree `bwrap`/Landlock confinement, environment credential stripping
    (`GH_TOKEN`, `SSH_AUTH_SOCK`, `GPG_AGENT_INFO`, SMTP), ACP permission
    rejection of path escapes / `git send-email` / `git push` / `git commit -S`,
    trailer/signature guards (`Signed-off-by`, unverified `Tested-by`),
    single-use SHA-256-bound `approval_token` validation, and `audit_log`
    persistence.
  - Ensemble `(file, hunk, ±3 lines)` spatial clustering, per-agent timeout
    partial degradation, and consensus vs. divergence preservation.
  - SQLite WAL/FTS5 migrations, draft/viewed persistence, `ts-rs` contract
    sync, and Diff / margin-card transitions (adopt/revert draft, keyboard
    flows).
  - Avoid brittle implementation-mirroring tests or wall-clock sleeps.
- Keep unit and integration tests 100% deterministic, isolated, and offline:
  - Never hit live `lore.kernel.org`, GitHub APIs, SMTP servers, or live AI
    providers in automated tests; use anonymized mbox/JSON/ACP-stdio fixtures
    and mocked drivers/CLIs.
  - Use temporary directories and ephemeral git repositories for worktree /
    `b4` / PTY tests, and in-memory or temporary SQLite databases for `sqlx`
    DAO and migration verification.
  - Inject clocks or controlled channels so timeout and ensemble fan-out tests
    never rely on `sleep`.
- Verification workflow (matching the active milestone scaffold):
  1. **Static prototype (`M0`, `design/prototype/`)**: verify
     `design/prototype/index.html` loads cleanly with no runtime/console errors
     and preserves keyboard, Diff, reply, and persistence flows.
  2. **Rust daemon (`corantod`, `M1+`)**:
     - Run targeted crate tests first:
       `cargo test -p <crate> <test_name>`
     - Run workspace tests, lints, and formatting checks:
       `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`
     - Regenerate and verify `ts-rs` TypeScript type exports whenever shared
       API or domain types change.
  3. **Frontend (`React` / `TS`, `M1+`)**:
     - Run the workspace typecheck, lint, unit/component tests, and production
       build scripts defined in `package.json` (e.g., `pnpm typecheck`,
       `pnpm lint`, `pnpm test`, `pnpm build`).
  4. **Tauri v2 shell (`M3`)**:
     - Verify both browser direct-connect mode and Tauri desktop build/bundle
       checks whenever Tauri configuration or shell bridges change.
- Fix failures and rerun checks. Never silence errors, skip valid tests, or
  report an unrun check as passing.

## 5. Git Workflow, Commits & Boundaries

- **Strict autonomy boundaries**:
  - Never commit, push, amend, rebase, force-push, or create PRs/Issues
    (including drafts) unless explicitly requested by the user.
  - Never overwrite or discard uncommitted user changes.
- **Commit conventions (Conventional Commits, English)**:
  - Format: `<type>(<scope>): <imperative summary>` (scope optional).
  - Standard types: `feat`, `fix`, `refactor`, `docs`, `test`, `build`, `ci`,
    `chore`, `perf`, `style`.
  - Scopes follow repository crates and areas: `daemon`, `api`, `db`, `mail`,
    `github`, `worktree`, `pty`, `acp`, `mcp`, `ensemble`, `guardrail`,
    `sandbox`, `ui`, `diff`, `reply`, `tauri`, `prototype`, `docs`.
  - Keep each commit focused on one logical, verified milestone. Mark breaking
    schema, API, or protocol changes with `!` and explain migration steps in a
    `BREAKING CHANGE:` footer.
  - When a body is needed, write 1–2 short factual paragraphs explaining prior
    behavior, motivation, and new behavior. Avoid stock filler, diff
    restatements, and cargo/test output logs inside commit messages.
  - Inspect the staged diff before committing; never stage `.env*`, SMTP or
    GitHub tokens, SSH/GPG keys, raw private email/mbox dumps, `~/.coranto/`
    local state, or build outputs (`target/`, `dist/`, `node_modules/`).
- **Handoff summary** (always in conversation, separate from commit messages):
  concisely report the root cause or change, affected crates/frontend
  modules/protocols, test coverage rationale, exact verification commands and
  results, and any remaining gaps.
