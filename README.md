<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/brand/svg/coranto-logo-dark.svg" />
    <img alt="Coranto" src="design/brand/svg/coranto-logo-light.svg" width="260" />
  </picture>
</h1>

<p align="center"><strong>Review GitHub pull requests and mailing list patches on your own machine.</strong></p>

<p align="center">
  <a href="README-zh.md">简体中文</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#your-first-review">Your first review</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="#contributing">Contributing</a>
</p>

Coranto brings the discussion, diff, test output, and your draft reply into one workspace.
You can check out a change in a separate Git worktree and run tests without disturbing
the branch you're working on. Use a browser, connect to a build machine over SSH, or
run the desktop app.

**Does the patch still work after merging with its target branch?** Coranto can check
the proposed revision and a local trial merge separately. If the merge conflicts, you
can see which files conflict. If a test fails, you can read the log alongside the diff
and turn the failure into a review comment. Nothing is pushed to the target branch.

<p align="center">
  <img alt="Coranto review workbench showing unified GitHub PR and mailing list inbox, syntax-highlighted diff, inline margin discussion, and agent bar" src="docs/assets/workbench-preview.png" width="100%" />
</p>

## Quick start

On macOS, install the Xcode Command Line Tools with `xcode-select --install`.
Build from source on Linux or macOS with Git, stable Rust (1.88 or newer), Node.js
22 or newer, and pnpm 10. For GitHub reviews, install the GitHub CLI and run
`gh auth status` on the machine that will run Coranto. Use `gh auth login` if needed.

```sh
git clone https://github.com/MiaoForge/coranto.git
cd coranto
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
if [ "$(uname -s)" = Darwin ]; then export CARGO_PROFILE_RELEASE_STRIP=none; fi
cargo build --release --locked --workspace
./target/release/corantod --static-dir frontend/dist
```

Open **[127.0.0.1:3737](http://127.0.0.1:3737)**. The daemon serves the UI and API
on the same port. The workspace build includes the helpers for agent sessions and
Linux sandboxing. On macOS, see the [build notes](docs/deployment.md#macos).
The interface is currently in Simplified Chinese.
You can read diffs and draft reviews without an AI provider.

## Your first review

### GitHub pull requests

1. Open **Settings → Repositories** (设置 → 仓库接入). Search for `owner/repo`,
   select the result, and click **Add repository** (添加仓库). Keep automatic cloning
   enabled to let Coranto manage Git objects, or supply an existing checkout.
2. Select the repository in the inbox. Search by PR number, such as `#42`, or filter
   by label or author. **Related to me** (与我相关) groups PRs you authored, participated in, or
   were asked to review.
3. Open a PR. Follow a thread from **Discussion** (讨论) to **Changes** (改动).
   Compare the diff side by side, mark files as viewed, and draft inline comments.
4. In **Build** (构建), prepare a worktree and run a build or test recipe. Check
   which revision ran and inspect the output before citing it in your review.
5. In **Reply** (回信), edit the summary and inline comments. Stop here to keep
   a local draft. To publish, choose a review decision, inspect the preview, and
   confirm. For a standalone comment, use **Post comment** (发评论) in Discussion.

Coranto fetches the PR list in pages. Opening a PR loads its discussion and diff.
With managed repositories, worktrees share a Git object store, and Coranto fetches
missing PR commits when it prepares a worktree. For large projects, you can also
disable automatic cloning and start with metadata only.

### Mailing list patches

Install `lei` and `b4` on the daemon host. Add the local Git repository in Settings,
then configure a list under **Subscriptions** (订阅规则). Open a patch series and use
`range-diff` to see what changed since the previous revision.

Reply to the relevant message from the diff. Coranto keeps the recipients, thread
headers, and quoted context together in a plain-text email. Check the recipients
and trim the quoted text before confirming delivery. Configure `git send-email`
before sending mail.

## Ask a coding agent

Open a PR, select **Ask Agent** (问 Agent), and ask a question like this one.

> Review this PR. Can you reproduce the bug on the target branch and show which test
> covers the fix?

Follow the build steps and logs in the conversation. Open a finding to jump to its
line, ask a follow-up, or select **Adopt to draft** (采纳到草稿) to edit the suggested comment.
Adopting a suggestion saves a draft. Publishing it requires your confirmation.

To compare independent reviews, open **Ensemble Review** (聚合评审) in Changes and select multiple
agents. Coranto groups findings near the same lines and shows where agents disagree
and which agents returned only partial results.

For Codex, install the Codex CLI and its Agent Client Protocol (ACP) adapter on the
daemon host. Make sure both executables are on the daemon's `PATH` before starting it.

```sh
npm install -g @openai/codex @agentclientprotocol/codex-acp
codex login
codex login status
codex-acp --version
```

You can also use `omp`, `agy`, or another ACP adapter via `--generic-acp-bin`.
On macOS, agent sessions and sandboxed builds use Seatbelt through `/usr/bin/sandbox-exec`. See the [macOS guide](docs/deployment.md#macos)
for local desktop packaging and tool requirements. Linux uses Bubblewrap (`bwrap`)
or Landlock. Managed CMake verification on Linux requires Bubblewrap.
An agent running on your machine may still send code to its model provider.

## Where Coranto runs

| Mode | How to start |
| --- | --- |
| Local browser | Follow the [quick start](#quick-start). Run `./target/release/corantod --help` for configuration options. |
| Remote build machine | Run Coranto on the host, then run `ssh -N -L 13737:127.0.0.1:3737 user@host` locally. Open [localhost:13737](http://localhost:13737). |
| Desktop | Install the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) and Tauri CLI v2, then run `(cd src-tauri && cargo tauri dev)` (see [Deployment & Access Modes](docs/deployment.md) for local packaging). |

The daemon host holds the database (`~/.coranto/coranto.db`), worktrees
(`~/.coranto/wt/`), and logs (`~/.coranto/logs/`) by default. On Linux, managed
repositories live under `$XDG_DATA_HOME/coranto/repositories/`, normally
`~/.local/share/coranto/repositories/`. With SSH forwarding, these files stay on
the remote machine.

## Documentation

- [Documentation index](docs/README.md) · [Getting started](docs/getting-started.md) · [Review workflows](docs/workflows.md)
- [Coding agents & Ensemble](docs/ai-agents.md) · [Deployment & access modes](docs/deployment.md)
- [Configuration & data](docs/configuration.md) · [Security & safeguards](docs/security.md) · [Troubleshooting](docs/troubleshooting.md)

## Contributing

Start with the [contributor guidelines](AGENTS.md) and [open issues](https://github.com/MiaoForge/coranto/issues).
The [Rust daemon](crates/corantod/) runs Git, builds, and review sessions. The
[React frontend](frontend/) is shared by the browser and the [Tauri shell](src-tauri/).

For frontend development, keep the daemon running and start `pnpm --dir frontend dev`
in another terminal. Open [localhost:5173](http://localhost:5173).

<details>
<summary>Run the workspace checks</summary>

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
pnpm --dir frontend typecheck
pnpm --dir frontend lint
pnpm --dir frontend test
pnpm --dir frontend build
```

</details>

## License

[GNU General Public License v3.0 only](LICENSE)
