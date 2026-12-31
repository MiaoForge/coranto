# Coding Agents & Multi-Agent Ensemble

Coranto orchestrates locally installed, locally authenticated Coding Agents
over the **Agent Client Protocol (ACP)** (stdio JSON-RPC 2.0) and **Coranto
MCP**. You do not configure cloud API keys inside Coranto; each provider uses
its own local login on the daemon host.

> **Privacy & sandbox note:** Running a local coding agent still sends prompts
> and code context to that provider's configured model backend. Locally,
> By default, Coranto confines agent writes to permitted directories using macOS Seatbelt, Linux
> Bubblewrap or Landlock and strips local credentials from the subprocess environment.
> See [Security & Safeguards](security.md).

## Workbench chat

Open **AI** in the Workbench toolbar while browsing files, changes or commits.
The primary checkout (including `main`) works even with no changes. You can also
select an existing development worktree. No PR or extra checkout is required.

Ask about code, make edits or request a review in the same conversation. Save
editor changes before sending. The agent reads the current checkout and can run
commands there. Use **+** to include a file reference, selection, diff or pasted
terminal output. Click a file reference like `llvm/include/llvm/IR/Instruction.h:64`
in a reply to open the editor at that line. Check the resulting edits under **Changes**.

The optional [full access setting](security.md#optional-full-access-development)
allows the agent to use files and local login stores outside the repository.
Code navigation stays inside the selected checkout. For a separate snapshot,
use **Self-review** from the changes view or reopen a review from its history.

Coranto keeps separate threads per repository, checkout and branch
(or commit for detached HEAD). Switch back to resume a conversation. A checkout
change invalidates a pending send for the previous branch. Avoid switching the
branch externally during an active run.

## Local self-review

Open **Workbench** in the icon rail and connect a Git checkout on the daemon host.
Use the branch menu at the foot of the file list to switch between registered
worktrees. Choose a local branch and **Open in new worktree** to check it out
separately, or **New workspace** to create a new branch from an existing ref.
The last checkout is remembered per repository on this device. Ahead and behind
counts use local tracking refs without fetching. Coranto creates these development
checkouts under `~/.coranto/workspaces/` by default. Use Git to manage them.
The checkout selector excludes isolated review worktrees.

- **All changes** compares the working tree, including non-ignored new files,
  against HEAD. Check the file list for secrets before preparing a snapshot.
- **Unstaged** compares the working tree against the index. **Staged** compares
  the index against HEAD. Stage or unstage whole files or individual text hunks
  in these views. The daemon rejects an outdated selection. Refresh after edits.
- **Commit** compares a recent commit with its first parent. **Branch** starts
  at the merge base. **Merge preview** computes a local merge without checking
  out either ref. Fetch upstream changes with Git before comparing remote refs.

Select a file in either group to inspect its diff. The floating review bar
follows the selected group. Choose **All changes** in its scope menu to include
both groups. Use **Commits** for history and the branch menu for comparisons.

**Self review** freezes the entire selected scope, including files hidden by the
file filter. Coranto saves a local diff and prepares a detached worktree using
Git objects in the repository. This leaves your branch and index in place.
Inspect the prompt, choose a provider and send it to begin review. The build
drawer shows recorded checks and supports the repository's build recipes. Full
reviews use the same verification tools and eligible shared caches as PR reviews.
Open **Review history** to revisit earlier worktrees and their conversations.
Manage review worktree space in **Settings → Storage**.

Use an initialized checkout with a commit and resolve index conflicts first.
Git output is limited to 8 MiB per operation. The commit picker lists the most
recent 50 commits. Review snapshots stay out of the inbox and have no upstream
PR number. Creating a snapshot never publishes code or sends a review.

### Editing a local checkout

Open **Files** to browse one directory at a time. Use Ctrl+P (Cmd+P on macOS)
to search by file name or path, optionally followed by `:line:column`. Quick
open returns up to 100 tracked or non-ignored matches. **Edit** opens the
current working copy even when the diff shows a commit or an older snapshot.
The editor loads Monaco on demand. Tabs and unsaved text stay in memory per
checkout until closed or the page is reloaded. Save with Ctrl+S or Cmd+S.
Saving updates the working copy and refreshes the diff without staging it.
The local audit log records the repository, checkout hash, relative path and
before/after content hashes. The save event contains no source text.

The daemon accepts existing UTF-8 source files up to 1 MiB. It rejects symlinks,
Git metadata, ignored untracked files and common credential paths. The active
file is checked periodically and on focus. If the disk version changes while you
edit, compare the versions, reload or keep your draft and explicitly save again.
External editor links resolve on the browser device, which may have different
paths from an SSH-forwarded daemon.

For C, C++ and Objective-C, opening a file starts analysis immediately. After an
edit the editor waits 300 ms for typing to pause. Syntax colors are available
independently of clangd. Switching back to a tab restores matching semantic colors
while the daemon refreshes them. Hover over a symbol for its type, signature and
available documentation. Press F8 to inspect the next diagnostic.

The daemon retains up to four recent documents per active checkout, with a combined
source budget of 2 MiB. At 3 GiB of resident memory it reduces the limit to two,
and at 4 GiB to one. These are eviction thresholds, not a hard process limit.
On the next analysis after 60 seconds it reopens an unchanged document to refresh
dependencies. Only the active document can contain unsaved changes.

The daemon runs `/usr/bin/clangd` in a network-isolated
Linux bubblewrap sandbox with read-only project mounts.
The daemon looks for `compile_commands.json` in the checkout root and `build/`,
then tries the main checkout's `build/` for linked worktrees. Shared generated
headers may differ from the current branch. Without a database clangd uses
fallback flags. If clangd or bubblewrap is unavailable, syntax coloring remains
available. Diff views always use TextMate syntax coloring.

In an active C-family source file, type a member access operator or press
Ctrl+Space for clangd completions. Tab accepts a suggestion and moves through
argument placeholders. Use F12 or Ctrl+click to follow a definition. Shift+F12
jumps to a single use or opens a list of references grouped by file. Double-click
a result to open it in a workbench tab. These actions never save the draft.
### Shared clangd index

Click the clangd status below the editor to see the file state, background progress,
mounted snapshot ID, compilation commands, reindexed files, failures and logs.
**Restart server** reloads the editor service without saving the draft. **Check
for updates** uses the local main commit and reuses compatible shards. **Rebuild
from scratch** bypasses the previous shards. Cancelling a build preserves the
last published generation.

Every 24 hours the daemon checks main, using the LLVM compiler warmer's local
upstream mirror when available. It extracts a separate source tree and runs
low-priority clangd with the primary compilation database. Changing the database,
its location or the installed clangd invalidates the baseline. Only translation
units covered by the database and their included headers can be indexed. Fix
missing generated headers in the primary build and rebuild if coverage is partial.

Snapshots live under the repository's XDG data directory in `clangd-v1`. **Settings
→ Storage** shows their revisions, sizes and timestamps. Automatic cleanup keeps
one snapshot per UTC week for 30 days and protects the current and mounted copies.
Removing history does not clear the compiler cache.

Compatible worktrees map their own sources to the paths in the shared compilation
database. Each clangd process checks the cached shards and writes changes to a
private temporary overlay. Switching worktrees discards this overlay. An independent
worktree compilation database takes precedence. Without a compatible snapshot or
overlay support the editor uses the dynamic index. Results may be incomplete while
loading, after compile errors or outside the configured build targets. Reindexed
files and queued commands are different units, not a cache hit percentage.

For compatible AI reviews the daemon can supply a few relative reference locations
for changed symbols as untrusted hints. This is best effort and never substitutes
for verification. Navigation stays within the selected checkout and excludes system
headers and shared build outputs.

Open a diagnostic in build logs or a new-side review finding to jump to source.
**Preview edit** is available for structured suggestion blocks. Applying a
suggestion requires matching original lines and updates only the editor draft.
Use Undo to reverse it, or save and return to Diff for another review. Build
and review actions operate on saved Git changes in an isolated snapshot.

## Supported Local Providers

`corantod` concurrently probes the daemon's `PATH` for the following ACP
providers:

| Provider | Executable(s) | Setup Notes |
| --- | --- | --- |
| `codex` | `codex` and `codex-acp` | Install both globally and sign in with `codex login` (see below) |
| `omp` | `omp` | Must be installed and signed in locally on the daemon's `PATH` |
| `agy` | `agy` | Must be installed and signed in locally on the daemon's `PATH` |
| `generic_acp` | Configured via `--generic-acp-bin <path>` or `CORANTO_GENERIC_ACP_BIN` | Any compatible stdio ACP adapter binary |

### Provider settings

Open **Settings → AI providers** to inspect executable paths and versions, rescan
after signing in, or select the default provider for new chats. Choose another
default before disabling the current one. Model and reasoning defaults apply to
new chats and Ensemble reviews. Existing threads retain their own selections.
The daemon stores preferences in `providers.json` in its data directory.

Expanding a provider can start an ACP session to list models without sending a
prompt. **Test connection** sends a short message in an empty, isolated directory
and may use quota. A successful check requires a visible `CORANTO_OK` reply.
An unknown CLI login status alone does not indicate a failed connection.
OMP uses a separate session directory for reviews. Models that depend on the
interactive CLI's private credential store may be absent from the isolated list.

### Setting up Codex

Install both the Codex CLI and its ACP adapter on the daemon host, then sign
in:

```sh
npm install -g @openai/codex @agentclientprotocol/codex-acp
codex login
codex login status
codex-acp --version
```

Both `codex` and `codex-acp` must be discoverable on the daemon's `PATH`
before starting `corantod`.

## Single-Agent Review Sessions

1. Open a PR or patch series and select **Ask Agent** (问 Agent).
2. Choose an available provider and ask a question—for example:
   > Review this PR. Can you reproduce the bug on the target branch and show
   > which test covers the fix?
3. Coranto prepares the isolated worktree, launches the agent inside the OS
   sandbox, and streams public replies, tool activity and build progress.
4. Click any structured finding to jump to its `file:line` in **Changes**,
   ask follow-up questions, or click **Adopt to draft** (采纳到草稿) to turn a
   suggestion into an editable review comment.

**Activity (运行过程)** opens during a run. Expand an action to inspect its safe
operation name, elapsed time, exit code and classified diagnostic when available.
Retries stay separate. The failed count remains visible when the turn folds.
Open linked verification logs for build evidence. Raw arguments, terminal streams
and private thoughts are excluded. Scroll up to pause following, then select
**Jump to latest (跳至最新)** to resume. Older turns retain their original labels.

The daemon keeps completed turns in `~/.coranto/coranto.db` by item and revision.
For Codex and OMP it also saves private JSONL snapshots under
`~/.coranto/agents/<provider>/sessions/`. With a custom database location the
daemon uses its configured state directory. Treat these files as private conversation
history. They can contain source code and tool output.

A follow-up restores a copy into a fresh sandbox for the same provider and working
directory. The original snapshot remains available to other branches of the conversation.
Coranto falls back to bounded conversation replay if native resume is unavailable.
On startup it imports remaining temporary sessions referenced by this database.
It does not import unrelated CLI conversations, login files or configuration.

## AI usage

Open **Settings → AI usage**, click the chart in the composer or type `/usage`.
The environment is the connected daemon, including when using an SSH tunnel.

- **Limits** shows the last saved readings first. Startup only reads local data.
  Opening Limits or expanding chat checks for missing or five-minute-old readings
  using the signed-in CLI on the daemon host. Chat only checks its selected provider.
  A visible window reset or an agent completion received by a connected client also
  triggers a check. These checks can contact the provider. Concurrent clients share
  probes. After a failure the last reading is marked stale and automatic retries
  wait one minute. Choose **Refresh** after switching accounts to bypass the cooldown.
  Codex shows a shortened account fingerprint when available. Antigravity can omit
  account identity. Pi and OMP have no supported subscription probe.
- **Tokens** reads Coranto single-agent runs from SQLite. The daemon uses the
  isolated Codex or OMP ledger when it covers all per-call ACP counters, including
  anonymous calls. Otherwise it keeps the ACP counters. It excludes earlier turns, repeated
  events, context occupancy and cumulative updates. Neither view scans local tool
  history or includes calls from other applications.
- Select the last 24 hours or 7, 30 or 90 local calendar days. Select a model to see
  sessions or group by day. Input includes cache reads and writes. Output includes reasoning.
- **Cost** uses the same observations. It prefers reported amounts and otherwise
  estimates standard API costs for known models using a bundled subset of T3 Code’s
  LiteLLM rate snapshot from December 2026. Speed, context tiers and cache TTL are
  unavailable. Select a model to override USD rates per million tokens in this browser.
  Reset restores the default. Missing prices are excluded and an asterisk marks partial
  amounts. Estimates and savings do not indicate the amount charged for a subscription.

The view includes up to 10,000 observations. Snapshot processing is bounded to
256 MiB per turn. Missing counters and interrupted runs can leave gaps.

## Multi-Agent Ensemble Reviews

To cross-check a change with multiple independent agents:

1. In the **Changes** tab, open **Ensemble Review** (聚合评审) and select two
   or more local providers.
2. Coranto fans out the review concurrently and collects structured findings
   through Coranto MCP (`coranto-mcp-stdio`).
3. Findings are clustered spatially by `(file, hunk, ±3 lines)`:
   - **Consensus:** Multiple providers flagged the same region.
   - **Disagreement:** Providers differed on severity or assessment.
   - **Partial / truncated results:** If a provider timed out, failed, or only
     inspected a truncated diff, Coranto displays that explicitly alongside
     the results rather than hiding it.
4. Adopt any individual finding into your Reply draft with one click (and
   revert it if you change your mind).

## Author Iteration Loop

When you are the author of a PR or patch series and have collected reviewer
comments:

1. Select the feedback items you want to address in the **Author Feedback
   Checklist**.
2. Start an author iteration run inside the item's isolated worktree.
3. Coranto enforces fail-closed OS sandboxing (Seatbelt, Bubblewrap or Landlock),
   intercepts ACP permission requests, and runs local verification commands
   before presenting the resulting diff for your review.
4. Agents are blocked from adding `Signed-off-by:` trailers or unverified
   `Tested-by:` trailers, and can never push branches or send mail.

## Requirements & Limitations

- Agent sessions, author iteration and confined builds require a working sandbox.
  Coranto uses [Seatbelt on macOS](deployment.md#macos) or Bubblewrap and Landlock
  on Linux. Managed CMake verification requires Seatbelt or Bubblewrap.
- **Optional feature:** You can inspect diffs, run manual builds in the
  worktree, and draft/publish reviews without installing any AI provider.
