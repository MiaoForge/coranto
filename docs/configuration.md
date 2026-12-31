# Configuration & Data

Most runtime settings are configured via `corantod` command-line flags or
matching `CORANTO_*` environment variables. Run `corantod --help` at any time
to see the exact options built into your binary.

> **Settings UI note:** Repositories, subscriptions, backups, logs, shortcuts,
> and read-only environment status are managed inside the web UI (**Settings**
> / `Cmd/Ctrl + ,`). Editing CLI paths, identity lists, and sandbox toggles
> from the UI is not yet wired—set those via the CLI flags or environment
> variables below.

## Interface language

Open **Settings → General → Interface language** (设置 → 常规 → 界面语言) to choose
English, Japanese, Simplified Chinese (default), or Traditional Chinese for Taiwan
or Hong Kong. The change takes effect immediately. Each browser profile or desktop
webview stores its own preference locally. If storage is unavailable, the choice
lasts until reload.

Coranto leaves PR content, email, code, drafts, and raw daemon and tool output in
their original language.

## Local fonts

In **Settings → General**, open either font picker. Type part of a family name
and use the arrow keys or pointer to preview it. Enter applies the choice and
Escape cancels. The code picker lists fixed-width families first among local fonts.

Choose a preset or enter a whole number in pixels for the interface (10–24)
and code including diffs (8–36). Valid changes preview immediately. Press Escape
to undo an edit or Enter to finish. Invalid entries revert on blur.

The desktop app stores both families and sizes in `fonts.json` in its app
configuration directory, outside the installation. Settings survive restarts
and upgrades. Older files with only family names still work. In a browser, select
**Load local fonts** to request access. If the browser cannot list fonts, type
the complete family name and select the option to use it. Missing fonts fall
back to the system stack. Browser choices are saved per origin. The font list
stays on the viewing device, including when connecting over SSH.

## `corantod` CLI Flags & Environment Variables

### Network & Authentication

| CLI Flag | Environment Variable | Default | Description |
| --- | --- | --- | --- |
| `--bind <addr>` | `CORANTO_BIND` | `127.0.0.1:3737` | Listen socket address (loopback required unless `--allow-non-loopback` is set) |
| `--allow-non-loopback` | `CORANTO_ALLOW_NON_LOOPBACK` | `false` | Opt into binding a non-loopback address (automatically requires a bootstrap secret) |
| `--static-dir <path>` | `CORANTO_STATIC_DIR` | `frontend/dist` | Directory containing built frontend assets |
| `--bootstrap-secret <secret>` | `CORANTO_BOOTSTRAP_SECRET` | *(unset)* | Require this token to create a browser session (even on loopback) |
| `--require-bootstrap-secret` | `CORANTO_REQUIRE_BOOTSTRAP_SECRET` | `false` | Require a bootstrap secret on loopback; auto-generates one if `--bootstrap-secret` is omitted |
| `--bootstrap-secret-file <path>` | `CORANTO_BOOTSTRAP_SECRET_FILE` | *(auto when needed)* | Path where the active bootstrap secret is written with mode `0600` (never logged) |
| `--trusted-origin <origin>` | `CORANTO_TRUSTED_ORIGINS` | *(empty)* | Comma-separated extra allowed origins (e.g., `http://localhost:5173`, `tauri://localhost`) |
| `--ready-file <path>` | `CORANTO_READY_FILE` | *(unset)* | Write `{"listen_addr":...,"pid":...}` atomically once bound (mode `0600`, removed on exit) |

### Identity & Paths

| CLI Flag | Environment Variable | Default | Description |
| --- | --- | --- | --- |
| `--github-login <login>` | `CORANTO_GITHUB_LOGINS` | *(empty)* | Comma-separated GitHub login(s) for automatic **Authored** role detection |
| `--mail-address <addr>` | `CORANTO_MAIL_ADDRESSES` | *(empty)* | Comma-separated email address(es) for automatic **Authored** role detection |
| `--db-path <path>` | `CORANTO_DB_PATH` | `~/.coranto/coranto.db` | SQLite database file path |
| `--worktree-root <path>` | `CORANTO_WORKTREE_ROOT` | `~/.coranto/wt` | Root directory for isolated detached review worktrees |
| `--wt-root <path>` | `CORANTO_WT_ROOT` | `--worktree-root` | Root directory confining interactive PTY terminal sessions |
| `--pty-shell <path>` | `CORANTO_PTY_SHELL` | *(user shell)* | Shell executable override for the embedded PTY terminal |

### External Toolchains & ACP Providers

| CLI Flag | Environment Variable | Default | Description |
| --- | --- | --- | --- |
| `--git-bin <path>` | `CORANTO_GIT_BIN` | `git` | Path to system `git` |
| `--gh-bin <path>` | `CORANTO_GH_BIN` | `gh` | Path to system GitHub CLI (`gh`) |
| `--lei-bin <path>` | `CORANTO_LEI_BIN` | `lei` | Path to system `lei` |
| `--b4-bin <path>` | `CORANTO_B4_BIN` | `b4` | Path to system `b4` |
| `--generic-acp-bin <path>` | `CORANTO_GENERIC_ACP_BIN` | *(unset)* | Path or binary name for a custom `generic_acp` provider |

### Logging

| CLI Flag | Environment Variable | Default | Description |
| --- | --- | --- | --- |
| `--log-level <level>` | `CORANTO_LOG_LEVEL` | `info` (or `RUST_LOG`) | Baseline structured log level: `trace`, `debug`, `info`, `warn`, `error` |
| `--log-format <format>` | `CORANTO_LOG_FORMAT` | `text` | Stderr output format: `text` or `json` |
| `--log-dir <path>` | `CORANTO_LOG_DIR` | `~/.coranto/logs` | Directory for private rolling redacted JSONL log files |
| `--log-retention-days <days>` | `CORANTO_LOG_RETENTION_DAYS` | `14` | Days to retain stored logs (`0` disables time-based expiry) |

### Advanced Environment Variables

These optional environment variables tune cloning, sandboxing, and build
caches:

| Environment Variable | Purpose |
| --- | --- |
| `CORANTO_GIT_REFERENCE` | Path to a trusted local clone with the same upstream remote; initial managed clones reuse its objects via `--reference-if-able --dissociate` and do not depend on it afterward. |
| `CORANTO_LLVM_BUILD_DIR` | Path to an existing LLVM build directory so `llvm/llvm-project` PRs touching `clang/test` or `clang/unittests/Basic/` can reuse local `clang` and `FileCheck` inside the sandbox. |
| `CORANTO_LANDLOCK_EXEC` | Explicit path to the `coranto-landlock-exec` helper binary on Linux. |
| `CORANTO_DAEMON_BIN` | Explicit path to `corantod` when launched by `coranto-desktop`. |
| `CORANTO_API_TARGET` | Daemon URL proxied by Vite in dev mode (default `http://127.0.0.1:3737`). |

## Data & Cache Locations

All persistent files live on the machine running `corantod`:

| Path | Contents |
| --- | --- |
| `~/.coranto/coranto.db` | SQLite WAL + FTS5 database (items, cached discussions/diffs, drafts, outbound history, agent turns, audit log) |
| `~/.coranto/wt/<repo>/<item-id>/` | Isolated detached Git worktrees for builds, terminal sessions, and agent runs |
| `~/.coranto/logs/` | Private rolling redacted JSONL logs |
| `$XDG_DATA_HOME/coranto/repositories/<repo-id>/repository.git` | Managed bare Git clones on Linux (defaults to `~/.local/share/coranto/repositories/`) |

- **Project storage overview & cleanup:** The inbox footer shows a floating
  storage breakdown bar per repository (or across all repositories) covering
  managed Git repos, shared caches, worktree source files, `build-review`
  outputs, and SQLite metadata. Open **Settings → Workspace & Sync → Storage
  Management** (设置 → 工作区与同步 → 存储管理) to inspect worktrees and
  cache generations, pin worktrees you want to keep, manually remove clean
  managed worktrees or confirmed `build-review` directories, and set optional
  per-project logical size caps (in MB; `0` disables automatic pruning) for
  shared caches and build outputs.
- **Managed repository caches:** Managed Python bytecode caches are capped at
  ~128 MiB per store and mounted read-only into test views. Managed CMake
  baseline caches (`cmake-v1/`) persist per project, reuse `ccache` across
  generations (including cross-generation read-only cache reuse on `ccache`
  4.14+), and are mounted read-only during PR and trial-merge runs.
- **Attached Git repositories:** When you prepare a PR worktree or request a
  review, Coranto checks for the synchronized head and base commits. It fetches
  missing objects from the configured GitHub project without updating branches,
  tags, the index, your working files or `FETCH_HEAD`. Removing the repository
  from Settings does not delete your local files.

## LLVM compiler cache

For `llvm/llvm-project` with a managed clone or an attached Git checkout,
`corantod` checks upstream `main` every 24 hours while running. The first check
starts about a minute after startup. A first review can request the cache sooner.
The daemon retries failed background checks after an hour. Metadata-only
repositories do not trigger builds.

The cache lives under `$XDG_DATA_HOME/coranto/repositories/<repo-id>/cmake-v1/`.
For an attached checkout, a private shallow mirror in the adjacent `main.git/`
tracks the official upstream. This leaves the user's branches, index, and build
directory untouched. The initial download and Clang build can take considerable
time and disk space. Prewarming uses up to eight parallel jobs. The daemon keeps the
active cache and the latest publication from each earlier week for 30 days.
Weeks start Monday at 00:00 UTC. Reads and unchanged daily checks do not extend
retention. Cleanup waits for active builds to finish. A configured size limit
can evict entries earlier.

The daemon builds Clang and its test tools when the upstream commit, toolchain,
architecture, or build configuration changes. An unchanged key reuses the existing
generation. Only a successful build publishes a replacement. While it runs,
`verify_cmake` can still use the previous cache. PR and merge builds check the
active cache first, then weekly snapshots from newest to oldest. They mount
all snapshots read-only and use separate writable build directories. The
compressed compiler cache excludes linked binaries, archives and debug output
from a worktree's own build directory. This does not alter
manually configured recipes or commands run directly in a terminal.

Use **Settings → Storage** to inspect cache sizes or set a cleanup budget. Removing
a cache does not remove the attached checkout. The next review may need to rebuild.

## GitHub PR cache

The inbox reads PR rows directly from SQLite. Remote browsing updates these rows
in the background. The first page and the automatic refresh scheduler share a
per-query lock. The scheduler uses the original fetch time for its next deadline,
so a cache hit never extends the refresh interval. Manual sync forces a new first page.

| Cached data | Reuse and retention |
| --- | --- |
| Repository labels | Reuse the complete catalog for 24 hours. Keep it on refresh failure. |
| First page per filter | Reuse for 5 minutes. A shorter automatic interval still takes effect. |
| Subsequent pages | Reuse for 30 minutes. Load additional pages on demand. |
| Page counts and cursors | Show cached values for up to 24 hours during refresh. Keep the newest 256 entries per repository. |

Page writes prune old pagination metadata independently of labels, PR records,
discussion history, diffs and drafts. The browser requests local snapshots with
`?local=true` on the labels and PR page endpoints. These reads never invoke `gh`.
Changes to local counts can therefore appear without fetching the label catalog again.

## Automatic GitHub PR refresh

Open **Settings → General → GitHub PR automatic refresh** (设置 → 常规 → GitHub PR
自动刷新) to turn automatic reads off or change any interval. Preferences are saved
in this browser or desktop webview. The selected repository sets the scope. With
all repositories selected, every configured GitHub repository is eligible.

| What gets refreshed | Default interval |
| --- | --- |
| Current PR with pending checks or no checks | 30 seconds |
| Current PR with settled checks | 1 minute |
| Recently updated PRs involving you | 2 minutes |
| First page of recently updated open PRs | 5 minutes |
| All personal queue pages and cached PR closure checks | 15 minutes |
| Current PR details, including edits missed by the summary | 30 minutes |

Hidden windows and windows idle for six minutes stop requesting updates. Returning
to the page checks for overdue work. Active windows share deadlines in `corantod`.
The shortest requested interval can therefore apply across windows. Automatic reads
do not fetch Git objects or run custom subscriptions. Use **Refresh** for a full sync.

Personal refresh also reads one page of up to 100 recent account events per
repository via the GitHub REST API. Full sync reads up to three pages. Coranto
checks uncached candidates in batches of up to 20 using GraphQL.

The settings panel shows the latest successful refresh and GitHub GraphQL quota.
The daemon runs up to two automatic jobs at once and tracks a rolling budget of
1,000 GraphQL points per hour in memory. At half the account quota, intervals double.
Below 20%, only the current PR and recent personal queue updates continue at four
times their usual intervals. Below 10%, automatic reads pause until reset. GitHub
rate limits can also pause reads. Manual sync remains available, subject to GitHub
limits. Restarting the daemon clears its local accounting and leaves GitHub limits intact.

## Backups & Diagnostic Exports

From **Settings** (`Cmd/Ctrl + ,`):

- **Data & Backup:** Export a redacted JSON snapshot of your Coranto state
  (`GET /api/v1/export`). Secrets are stripped before export.
- **Logs & Diagnostics:** Inspect live structured logs (`GET /api/v1/logs`)
  and download a redacted diagnostic bundle (`GET /api/v1/logs/export`) when
  filing a bug report.
