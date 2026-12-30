# Coranto v0.1.1

Open a pull request from cache, catch up on the discussion and continue an agent
review after restarting Coranto. This release also adds a choice of five interface
languages and a macOS desktop build from source.

## Find and review changes

- **Related to me** separates PRs you opened, reviews requested from you and
  conversations you joined, including PRs where you only commented. Resize the
  groups, filter by cached repository labels and sort by review priority.
  [#257](https://github.com/MiaoForge/coranto/pull/257) · [#258](https://github.com/MiaoForge/coranto/pull/258)
- PRs and patch series open on **Discussion**. Cached PR data stays visible while
  updates arrive in the background. Adjust the refresh interval in Settings.
  [#259](https://github.com/MiaoForge/coranto/pull/259)
- Choose English, Japanese, Simplified Chinese or Traditional Chinese for Taiwan
  or Hong Kong. Repository setup accepts local paths starting with `~/`, and
  Coranto caches GitHub account and repository owner avatars.
  [#260](https://github.com/MiaoForge/coranto/pull/260) · [#261](https://github.com/MiaoForge/coranto/pull/261) · [#262](https://github.com/MiaoForge/coranto/pull/262) · [#263](https://github.com/MiaoForge/coranto/pull/263)

## Continue an agent review

- Choose a Codex model and reasoning effort, expand the activity timeline for a
  turn and switch tabs without losing your draft. Codex and OMP sessions can
  resume after a daemon restart.
  [#253](https://github.com/MiaoForge/coranto/pull/253) · [#265](https://github.com/MiaoForge/coranto/pull/265)
- Open **AI usage** from the queue footer or type `/usage`. Tokens and estimated
  costs cover completed single-agent turns that reported usage to Coranto.
  Unpriced models contribute tokens only. Limits reflect the signed-in accounts
  on the daemon host, including activity outside Coranto.
  [#266](https://github.com/MiaoForge/coranto/pull/266)
- Coranto fetches missing PR commits when preparing a worktree. LLVM PR and
  merge builds can reuse a shared, read-only compiler cache.
  [#264](https://github.com/MiaoForge/coranto/pull/264)

## Upgrading from v0.1.0

Stop the old daemon and back up `~/.coranto/` before upgrading. The database
migrates on startup. Coranto also imports available temporary sessions referenced
by its database. Keep `~/.coranto/agents/` private because session files can
contain source code and tool output.

For managed or attached LLVM checkouts, the daemon checks upstream `main` every
24 hours. The first build can use substantial CPU time and disk space. Coranto
keeps the active cache and weekly snapshots for up to 30 days. Set a storage
limit to reclaim older snapshots sooner. See the
[LLVM cache guide](https://github.com/MiaoForge/coranto/blob/v0.1.1/docs/configuration.md#llvm-compiler-cache).

## Installation

The attached packages are unsigned Linux x86_64 builds from Ubuntu 24.04.
Download your package and `SHA256SUMS` into the same directory and run
`sha256sum --check --ignore-missing SHA256SUMS`.

- **Desktop** — Install the `.deb` or `.rpm` with your package manager, or run
  `chmod +x coranto-v0.1.1-linux-x86_64.AppImage` and open the AppImage.
- **Server** — Run these commands on the host with your repositories and open
  http://127.0.0.1:3737 locally or through SSH port forwarding.

```sh
tar -xzf coranto-server-v0.1.1-linux-x86_64.tar.gz
cd coranto-server-v0.1.1-linux-x86_64
export PATH="$PWD:$PATH"
./corantod --static-dir dist
```

Linux agent sessions and sandboxed builds require Bubblewrap or Landlock.
Managed CMake builds require Bubblewrap. On macOS, follow the
[desktop build guide](https://github.com/MiaoForge/coranto/blob/v0.1.1/docs/deployment.md#macos).
Agent sessions and isolated builds there use Seatbelt through `sandbox-exec`.
[#255](https://github.com/MiaoForge/coranto/pull/255) · [#256](https://github.com/MiaoForge/coranto/pull/256)
