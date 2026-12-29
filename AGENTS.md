# Coranto Agent Guidelines

## 1. Investigation & Change Scope

- Read the affected files and nearby tests before editing. Consult the PRD in References
  before structural, product, protocol, sandbox, or schema changes. For UI work, also check
  the prototype and its guide. If requirements conflict with code or docs, flag them and ask.
- Separate verified facts from assumptions. Reproduce bugs through supported entry points
  using fixtures, real callers, or UI flows. Check both protocols and access modes where relevant.
- Fix root causes. Keep independent changes separate and avoid unrelated cleanup or speculative
  abstractions. Reuse shared types, formatters, validators, ACP/MCP schemas, and visual tokens.

## 2. Architecture & Hard Constraints

- Keep state, CLI orchestration, protocol delivery, and security enforcement in `corantod`.
  Tauri v2 stays a thin shell. Preserve HTTP/WebSocket parity with direct and SSH-forwarded
  browsers. Export shared Rust contracts with `ts-rs`.
- Use system `git`, `lei`, `b4`, `git send-email`, and `gh` with timeouts, structured output
  capture, and process-group cleanup. Use the shared `AcpClient` for local providers and
  Coranto MCP for structured results. Preserve Ensemble timeouts, partial results, attribution,
  and disagreements when clustering by file, hunk, and ±3 lines.
- Preserve SQLite WAL and FTS5. Use transactions for multi-step writes and tested forward
  migrations for schema changes. Never recreate release databases or lose user state or history.
- **Mailing List** replies are single 72-column plain-text emails. A margin reply targets the
  participant's Message-ID and address. Preserve `Re:`, `In-Reply-To`, `To`, `Cc`, inline `>`
  quotes, `[...]` trimming, and locked trailers. Never inject `@Author:` or extra Diff boxes.
- **GitHub PR** reviews batch a summary, decision, and per-`file:line` threads with `@mention`.
- Follow the prototype for layout and keyboard behavior. Preserve the four tabs in order
  (讨论 · 改动 · 回信 · 构建), custom Diff ordering, non-crossing margin connectors, per-file
  Viewed state, reversible suggestion adoption, and both build entry points.

### Sandbox and outbound safeguards

Use a detached worktree per review under `~/.coranto/wt/<repo>/<item-id>/`. On Linux, use
`bwrap` or Landlock to confine writes to that worktree and temporary directories. Strip
`GH_TOKEN`, `SSH_AUTH_SOCK`, `GPG_AGENT_INFO`, and SMTP configuration and credentials from
agent processes. Preserve all four gates.

1. Intercept ACP permissions. Allow in-worktree reads, builds, and verification. Reject path
   escapes, `git send-email`, `git push`, and `git commit -S`.
2. Block agent-written `Signed-off-by:` and require verified local build or test records
   for `Tested-by:`.
3. Require pre-send checks and a single-use `approval_token` issued by explicit human UI
   confirmation and bound to the exact payload's SHA-256 for every email, series, or PR review.
4. Persist AI suggestions, Ensemble votes, human edits, and dry-run snapshots in SQLite
   `audit_log`.

## 3. Code Style & Documentation

- Follow the PRD stack. Get explicit approval before introducing alternatives such as Electron,
  Monaco DiffEditor, conflicting `libgit2` writes, cloud relays, or custom LLM loops.
- Use typed Rust errors and propagate `Result`. Avoid `unwrap()` and `expect()` on runtime
  inputs. Clean up tasks and child process groups on cancellation and shutdown.
- Use strict TypeScript without `any` or unchecked casts. Keep local UI state in Zustand
  and daemon state in TanStack Query. Explain non-obvious invariants in comments.
- Write root docs and `docs/release/releasenote-<tag>.md` in English by default. Use `-zh`
  for Simplified Chinese. Keep active specs in `docs/`, frozen designs in `design/`, and
  superseded drafts in `docs/archive/`. Wrap prose at 80–100 columns where practical.

## 4. Testing & Verification

- Add focused regression tests for features and fixes. Assert observable behavior through
  supported paths. For bugs, verify failure before the fix when practical or explain the gap.
- Keep tests deterministic, isolated, and offline. Use anonymized fixtures, mocked CLIs and
  providers, temporary repositories and databases, and controlled clocks or channels.
  Never contact live services or rely on wall-clock sleeps.
- Run applicable checks when the corresponding project exists. Fix failures and rerun.
  Never silence errors, skip valid tests, or report unrun checks as passing.
  - **Prototype (M0)** — open the HTML directly. Check console errors, keyboard navigation,
    Diff, replies, and persistence.
  - **Rust (M1+)** — start with `cargo test -p <crate> <test_name>`, then run
    `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`.
    Regenerate and verify `ts-rs` exports when shared types change.
  - **Frontend (M1+)** — use the workspace scripts for typecheck, lint, tests, and production
    build (e.g. `pnpm typecheck`, `pnpm lint`, `pnpm test`, `pnpm build`).
  - **Tauri (M3)** — verify browser direct-connect and desktop build and bundle checks
    whenever shell configuration or bridges change.

## 5. Code Review

### Review guidelines

- In automated GitHub code reviews, post only P0 (critical) and P1 (high-priority)
  findings. Omit P2 and lower findings from inline comments, replies, and summaries.
  Do not raise their severity to report them. If none qualify, report no findings.

- Compare the same scenario on PR base and head. Report only introduced or worsened defects.
  For pre-existing issues, identify the new trigger or additional impact.
- Establish reachability with a reproducer or trace through real callers. Malformed inputs
  count when supported paths accept them. Check production guards before reporting.
- Anchor each finding to the responsible changed line. Describe the trigger, affected
  protocol or access mode, and observable consequence.

### Review Conversations & Follow-up

- Check existing threads against the latest revision before posting. Verify the original
  trigger even when the diff is outdated.
- Resolve or reopen only Codex-started threads when permitted. Resolve verified fixes and
  reopen regressions. Leave human and other bots' thread statuses unchanged.
- If a prior Codex P0 or P1 is verified fixed but you cannot resolve it directly,
  reply in that bot-only thread with exactly `Verified fixed at <sha>`, replacing
  `<sha>` with the full current PR head SHA. Never infer a fix from an outdated diff
  or the absence of a repeated finding.
- For persistent issues, reply in the existing thread with new evidence. Avoid duplicates
  and never claim a thread update that did not succeed.

## 6. Git Workflow, Commits & Boundaries

- **Strict autonomy boundaries**:
  - Never commit, push, amend, rebase, force-push, or create PRs/Issues
    (including drafts) unless explicitly requested by the user.
  - Never overwrite or discard uncommitted user changes.
- **Release preparation and publication**:
  - Open a dedicated PR from `release/vX.Y.Z` to `main` titled
    `chore: prepare vX.Y.Z release`. Keep packaging infrastructure changes separate.
    Merging this PR authorizes automatic publication after the release checks pass.
  - Align workspace, desktop, Tauri and frontend versions and affected lockfiles.
    Include `docs/release/releasenote-vX.Y.Z.md` in that PR. Compare with the previous
    tag (or use the full history for the first release). Lead with what changed for
    users, concrete workflows, important fixes and links to the relevant PRs. Document
    breaking changes, migration steps, limitations and installation where applicable.
  - Require PR review, CI and a packaging rehearsal. The release workflow rebuilds
    the merged revision, checks the packages and automatically publishes the tag and
    GitHub Release with the English notes as its body. Attach those notes and matching
    translations alongside the packages and checksums. Never move an existing tag
    or publish an existing draft as part of this automation.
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
  - Inspect the staged diff before committing; never stage `.env*`, SMTP or
    GitHub tokens, SSH/GPG keys, raw private email/mbox dumps, `~/.coranto/`
    local state, or build outputs (`target/`, `dist/`, `node_modules/`).
- **Issue titles and bodies**:
  - Follow the existing templates in `.github/ISSUE_TEMPLATE/`.
  - Apply appropriate existing repository labels with `gh issue create --label`
    (check `gh label list`, e.g., kind labels like `bug`, `enhancement`,
    `documentation`, plus matching `area:*` labels). Do not create new labels
    without user approval.
  - Write concise, natural English. Describe the requested feature or the
    observed problem in user-facing terms.
  - Include only necessary context and reproduction steps.
  - Review each user-provided image before filing an issue. Attach it only if
    it helps explain the problem or requested behavior. Omit redundant images.
    Redact sensitive details before uploading. If sharing permission is unclear,
    ask the user first.
  - Upload approved images with `gh issue create --attach` (or
    `gh issue comment` / `gh issue edit --attach`), using
    `'<file>#<alt text>'` for alt text and referencing the local path in the
    body when placing an image inline.
  - Avoid redundant explanations, implementation details, proposed solutions,
    and additional sections unless explicitly requested.
- **PR descriptions and commit bodies**:
  - Write GitHub issue and PR descriptions without hard-wrapping prose.
    Separate paragraphs with blank lines and let GitHub wrap the text.
  - Write PR titles as Conventional Commits. Preserve the wording of the final
    PR description when preparing the squash commit body.
  - Leave a blank line between the commit subject and body. Wrap commit body
    prose at 80 columns, including when preparing a squash commit.
  - Write 1–2 short, factual paragraphs in English. Describe the previous behavior
    in the past tense, explain its cause or impact, and state what happens now.
    Make the motivation clear to a reader of `git log` without the diff.
  - Omit stock headings, filler, file lists, and implementation walkthroughs.
    Keep build details, validation commands, results, and coverage in the handoff.
    Avoid `verify`, `test`, `testing`, and their variants in either body. If an
    essential identifier or quotation conflicts with this rule, ask before editing it.
  - Use backticks for identifiers, paths, options, and literal code. Preserve
    quoted diagnostic line breaks. Include issue references and attribution
    only when supported.
- **Handoff summary** (always in conversation, separate from PR and commit bodies):
  concisely report the root cause or change, affected crates/frontend
  modules/protocols, test coverage rationale, exact verification commands and
  results, and any remaining gaps.

## 7. References

- [User documentation](docs/README.md) — installation, workflows, configuration, and security guides.
- [Product requirements (archived)](docs/archive/PRD-zh.md) — historical scope, architecture, protocols, and milestones.
- [UI prototype](design/prototype/index.html) — visual design and interactive behavior.
- [Prototype guide](design/prototype/README.md) — workflows, shortcuts, and local preview.
- [Project overview](README.md) — features, technology stack, and repository layout.
