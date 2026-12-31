# Coranto v0.1.2

Review local changes before opening a pull request. The new **Workbench** lets you
compare branches, stage individual hunks, edit source and revisit agent feedback
without leaving Coranto.

## Review a local checkout

- Open **Workbench** and select a checkout on the daemon host. Inspect staged or
  unstaged changes, compare a branch with its merge base, or preview a merge
  without switching branches.
- Choose **Self review** to capture the selected scope in an isolated worktree.
  The snapshot includes files hidden by the file filter. Check the scope and any
  new files before sending the prompt to your agent. Creating the snapshot does
  not publish a PR.
- Open a finding or a build location in Monaco. Use Ctrl+P (Cmd+P on macOS) to
  find a file and Ctrl+S (Cmd+S) to save it without staging. Save drafts before
  reloading the page. Unsaved text lives only in the current session.

[Workbench guide](https://github.com/MiaoForge/coranto/blob/v0.1.2/docs/ai-agents.md#local-self-review) · [#270](https://github.com/MiaoForge/coranto/pull/270)

## Navigate C and C++ code

Hover over a symbol for its signature and documentation, press F12 to jump to
its definition or Shift+F12 to find references. Recent tabs retain their colors
while clangd refreshes diagnostics. Compatible worktrees can reuse a shared
index. Open the clangd status bar to follow progress or **Settings → Storage**
to inspect snapshots. References may be incomplete while the index loads.

The language service requires Linux, Bubblewrap and `/usr/bin/clangd` on the
daemon host. Provide `compile_commands.json` in the checkout root or `build/`
for project-specific flags. Syntax coloring still works without clangd.
[Shared index guide](https://github.com/MiaoForge/coranto/blob/v0.1.2/docs/ai-agents.md#shared-clangd-index) · [#270](https://github.com/MiaoForge/coranto/pull/270)

## Other improvements

- Search and preview local interface and code fonts in **Settings → General**.
  Enter a font family by name if the browser cannot list installed fonts.
  LLVM premerge reports open collapsed so human replies stay in view.
  [#268](https://github.com/MiaoForge/coranto/pull/268)
- Chat and **AI usage** show saved account limits immediately and refresh stale
  readings in the background. If a refresh fails, the last reading stays visible
  and is marked as stale. [#269](https://github.com/MiaoForge/coranto/pull/269)

## Upgrade and installation

No manual database migration is needed from v0.1.1. Stop the old daemon before
upgrading and update the server and web assets together. The first full index
can use substantial CPU and disk space. Coranto checks for updates daily and
retains weekly index snapshots for up to 30 days.

The attached packages are unsigned Linux x86_64 builds from Ubuntu 24.04.
Download your package and `SHA256SUMS` into the same directory and run
`sha256sum --check --ignore-missing SHA256SUMS`.

- **Desktop** — Install the `.deb` or `.rpm` with your package manager, or run
  `chmod +x coranto-v0.1.2-linux-x86_64.AppImage` and open the AppImage.
- **Server** — Run these commands on the host with your repositories and open
  http://127.0.0.1:3737 locally or through SSH port forwarding.

```sh
tar -xzf coranto-server-v0.1.2-linux-x86_64.tar.gz
cd coranto-server-v0.1.2-linux-x86_64
export PATH="$PWD:$PATH"
./corantod --static-dir dist
```

Linux agent sessions and sandboxed builds require Bubblewrap or Landlock.
Managed CMake builds require Bubblewrap. On macOS, follow the
[desktop build guide](https://github.com/MiaoForge/coranto/blob/v0.1.2/docs/deployment.md#macos).
Agent sessions and isolated builds there use Seatbelt through `sandbox-exec`.
