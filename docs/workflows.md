# Review Workflows

Coranto unifies GitHub pull requests and mailing list patch series in a single
keyboard-driven workspace while keeping each protocol's reply and publishing
conventions intact.

## Unified Inbox

- **Personal queues:** When `--github-login` or `--mail-address` is configured,
  Coranto organizes items into **Authored** (我提交的) and **To review**
  (待我评审). For GitHub repositories, the **Related to me** (与我相关) view
  pulls open PRs across `review-requested:@me`, `author:@me`, and
  `involves:@me`, deduplicated by PR. Coranto also checks the signed-in user's
  recent GitHub activity for conversation comments, inline comments, and reviews
  that search missed. It remembers these matches locally while the PR stays open
  and the account stays the same. Older comments outside the activity window may
  be missed if GitHub search also omits them. You can override an item's role
  locally at any time.
- **Paged syncing & on-demand details:** Repository sync fetches recent open
  PR metadata in pages without downloading full diffs or comment bodies up
  front. Selecting a PR fetches its discussion, commits, checks, and diff into
  SQLite. When a newer listing needs fresh details, you can read the last
  local discussion and inspect the cached diff while the update runs. The preview
  shows its revision and stays read-only until the current snapshot arrives.
  If GitHub is unavailable, the preview remains visible with a retry action.
  A PR without a previous snapshot still needs an initial download.
- **Stopping an active sync:** You can cancel an in-flight repository sync
  without losing already-cached pages, local drafts, or other repositories'
  sync progress.
- **Search, filters, and sorting:**
  - Filter by PR number (e.g., `#42`), `author:`, `path:`, `is:open`, labels,
    draft status, merge conflict status, CI checks, review state, or full-text
    keywords (indexed via SQLite FTS5).
  - For a single GitHub repository, open **Filters → Labels** to search the
    label catalog locally. Select multiple labels to require all of them.
    The drawer reads cached labels and counts from SQLite before you open the
    menu. Counts reflect locally stored open PRs, including drafts. Opening
    the label picker checks the 24-hour catalog in the background. Local labels
    stay searchable during updates and the last complete catalog survives failures.
  - Sort cached items by update time, creation time, change size, or title.
    Merge readiness ranks PRs using local reviews, checks, conflicts and draft status.
    It does not guarantee that GitHub allows merging. Attention prioritizes review requests,
    then your own PRs with failing checks, conflicts or requested changes. Both rankings
    apply before pagination and preserve the three sections in the personal inbox.
  - Save frequently used filter combinations as custom views alongside the
    built-in views.

## The Four-Tab Review Workspace

Selecting an item opens four tabs in fixed order (switchable with keys `1`–`4`):

### 1. Discussion (`1` · 讨论)

- Read threaded community and review conversations in context.
- Click any `file:line` reference to jump directly to that line in the
  **Changes** tab.
- For your own PRs or patch series, use the **Author Feedback Checklist** to
  track reviewer requests across revisions.
- For standalone GitHub PR comments (outside a batched review), use **Post
  comment** (发评论) directly from Discussion.

### 2. Changes (`2` · 改动)

- **View modes:** Switch between **Unified** diff, **Split** side-by-side
  diff, and **`git range-diff`** (to inspect what changed between patch series
  revisions or force-pushes).
- **File navigation & tracking:** Reorder files, collapse/expand hunks, expand
  surrounding file context from Git, and mark individual files as **Viewed**
  (persisted in SQLite).
- **Margin cards:** Existing review comments, AI findings, and your inline
  drafts appear in non-crossing cards in the right margin linked to their code
  lines by SVG connectors.
- **Drafting inline comments:** Click a line or margin reply button to draft a
  comment. Adopting an AI suggestion (**采纳到草稿**) copies it into an
  editable draft—nothing is sent until you explicitly publish, and adoption is
  reversible.

### 3. Reply (`3` · 回信)

The composer adapts strictly to the item's protocol:

- **GitHub PRs:**
  - Compose a batched review with an overall summary, a review decision
    (**Comment**, **Approve**, or **Request changes**), and all pending
    `file:line` inline comments.
  - Detects stale HEAD revisions before submission and helps migrate inline
    comments when the branch has moved.
- **Mailing List patches:**
  - Composes a single 72-column plain-text RFC 2822 email.
  - Replying from a margin card targets that participant's `Message-ID` and
    address, preserving `Re:`, `In-Reply-To`, `To`, `Cc`, editable inline `>`
    quotes, and `[...]` context trimming.
  - Supports local Git identity trailers and daemon-verified `Tested-by:`
    trailers (only available when a matching local build/test passed on the
    exact revision).
  - For outgoing patch series, open **Series Prep** (`SeriesPrepModal`) to
    run `scripts/checkpatch.pl --strict`, resolve recipients with
    `scripts/get_maintainer.pl`, edit the cover letter, and reorder commits.
- **Non-destructive draft translation:** Request an AI translation suggestion
  without overwriting your current draft; you choose whether to apply it, and
  forbidden trailers are stripped automatically.
- **Pre-send dry-run & confirmation:** Clicking send/publish always runs
  pre-send validation and opens a confirmation modal showing the exact payload
  (recipients, headers, body, or batched PR comments). Delivery only proceeds
  after you confirm, which issues a single-use SHA-256-bound approval token.
  For `git send-email` patch series, partial failures can be resumed after a
  restart.

### 4. Build (`4` · 构建)

- **Isolated detached worktrees:** Coranto checks out each reviewed item in a
  detached worktree under `~/.coranto/wt/<repo>/<item-id>/`, leaving your
  personal working tree untouched. Worktrees use exclusive leases and report
  disk usage with per-worktree cleanup.
- **Build & test recipes:** Run configured multi-step build/test recipes with
  live streaming logs. On managed GitHub repositories without custom recipes,
  automatic verification can detect standard Python (`unittest`/`pytest`),
  locked offline Cargo, Go tests, or managed CMake/LLVM verification steps
  inside an offline sandbox.
- **Trial merge verification:** Coranto can test both the proposed PR HEAD and
  a local trial merge against the target branch using `git merge-tree`. Merge
  conflicts list the conflicting files and skip integration tests; integration
  test results are tracked separately and never push to the target branch or
  substitute for HEAD `Tested-by:` records.
- **Embedded terminal:** Open an interactive PTY terminal (`xterm.js`) scoped
  to the item's worktree to inspect files or run ad-hoc commands.

## Keyboard Shortcuts

Single-key shortcuts are automatically disabled while typing in inputs,
textareas, selects, or `contentEditable` fields.

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl + K` | Toggle command palette |
| `/` | Open command palette |
| `Cmd/Ctrl + ,` | Toggle Settings |
| `?` | Show keyboard shortcuts help |
| `Esc` | Close active modal, overlay, or Settings |
| `j` / `k` | Select next / previous item in inbox |
| `]` / `[` | Jump to next / previous patch or file target |
| `1` | Switch to **Discussion** (讨论) |
| `2` | Switch to **Changes** (改动) |
| `3` or `r` | Switch to **Reply** (回信) |
| `4` | Switch to **Build** (构建) |
| `b` | Toggle bottom/side drawer |
