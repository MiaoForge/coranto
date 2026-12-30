# Troubleshooting

## `corantod` starts, but the browser shows an API-only or blank page

Make sure you built the frontend and passed `--static-dir`:

```sh
pnpm --dir frontend build
./target/debug/corantod --static-dir frontend/dist
```

If you are running the Vite dev server (`pnpm --dir frontend dev`), open
`http://127.0.0.1:5173` instead of `3737`.

## `gh`, `lei`, `b4`, or `git` not found

- Check **Settings → Daemon & Environment** to see which binaries `corantod`
  detected.
- Ensure the executables are on the `PATH` of the shell that starts
  `corantod`, or pass explicit paths with `--git-bin`, `--gh-bin`,
  `--lei-bin`, or `--b4-bin` (or their `CORANTO_*_BIN` environment
  variables).
- For GitHub workflows, confirm `gh auth status` succeeds on the daemon host.

## Codex or another ACP agent is not detected

- For **Codex**, both `codex` and `codex-acp` must be installed and on the
  daemon's `PATH`:

  ```sh
  npm install -g @openai/codex @agentclientprotocol/codex-acp
  codex login
  codex login status
  codex-acp --version
  ```

- Restart `corantod` after updating `PATH` or installing new CLIs.
- For a custom ACP adapter, pass `--generic-acp-bin /path/to/adapter` (or set
  `CORANTO_GENERIC_ACP_BIN`).

## Agent session or sandboxed build fails closed

Coranto refuses to run coding agents, author iteration, or confined builds
when no supported sandbox is available. On macOS, check that
`/usr/bin/sandbox-exec` is present and permitted. See [macOS setup](deployment.md#macos).

On Linux, check the following prerequisites.

- Install **Bubblewrap** (`bwrap`) via your distribution's package manager
  (e.g., `sudo apt install bubblewrap` or `sudo pacman -S bubblewrap`), or
- Ensure the full workspace was built (`cargo build --locked --workspace`) so
  `coranto-landlock-exec` is available alongside `corantod`, and that your
  Linux kernel supports Landlock.
- Managed CMake/LLVM verification builds require `bwrap` specifically.

## SSH port forwarding shows an auth or origin error

- Keep `corantod` bound to loopback on the remote host
  (`--bind 127.0.0.1:3737`).
- Forward a local port directly to it:

  ```sh
  ssh -N -L 13737:127.0.0.1:3737 user@remote-host
  ```

- Open `http://localhost:13737` or `http://127.0.0.1:13737` directly (avoid
  reverse proxies that rewrite `Host` without matching `--trusted-origin`).
- If you enabled `--require-bootstrap-secret` or `--bootstrap-secret`, paste
  the token from the daemon's `0600` secret file into the `AuthGate` prompt.

## GitHub PR search hits the 1,000-result cap or loads slowly

- Use structured filters (labels, `author:`, `is:open`, or `#<number>`) to
  narrow large repositories like LLVM.
- You can stop an active sync from the UI without losing already-cached PR
  pages or local drafts.
- If a PR's remote HEAD changed while you were reading it, reload the PR
  before preparing a worktree or publishing a review.

## Collecting logs for a bug report

1. Open **Settings → Logs & Diagnostics** and download the redacted diagnostic
   bundle (`GET /api/v1/logs/export`).
2. Alternatively, inspect the private JSONL logs under `~/.coranto/logs/` (or
   run `corantod --log-level debug`).
3. Diagnostic bundles and log files automatically redact secrets, tokens, and
   authorization headers, but still review them before attaching to a public
   GitHub issue.
