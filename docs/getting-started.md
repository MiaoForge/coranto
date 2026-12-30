# Getting Started

This guide covers prerequisites, building Coranto from source, launching the
local daemon, and connecting your first repository or mailing list.

## Prerequisites

| Requirement | Needed For | Notes |
| --- | --- | --- |
| Linux or macOS | Sandboxed agents & builds | Bubblewrap or Landlock on Linux, Seatbelt on macOS |
| Xcode Command Line Tools | Building on macOS | See [macOS setup](deployment.md#macos) |
| `git` | Worktrees, `range-diff`, managed clones, context expansion | Required for most workflows |
| Rust >= 1.88 (`cargo`) | Building `corantod` and helper binaries | Workspace MSRV in `Cargo.toml` |
| Node.js 22+ & `pnpm` 10 | Building the React frontend | `frontend/package.json` |
| `gh` (authenticated) | GitHub PR sync, repo search, submitting PR reviews | Optional if you only use mailing lists |
| `lei`, `b4`, `git send-email` | Mailing list sync, trailer updates, sending patches/replies | Optional if you only use GitHub PRs |
| Local ACP CLI (`codex`, `omp`, `agy`, or custom) | Coding agent sessions, draft translation, Ensemble reviews | Optional; you can review and draft without AI |
| GTK 3 / WebKit2GTK 4.1 + `cargo-tauri` | Building or running the Linux desktop app | Optional; see [Deployment & Access Modes](deployment.md) |

### Verify GitHub CLI authentication (GitHub users)

On the machine that will run `corantod`:

```sh
gh auth status
```

If you are not signed in yet, run `gh auth login`.

### Verify mailing list tools (Mailing List users)

Install `lei` (from `public-inbox`), `b4`, and `git-send-email` on the daemon
host, and verify your Git identity and SMTP settings before sending mail:

```sh
git config user.name
git config user.email
git send-email --help >/dev/null
```

## Build from Source

```sh
git clone https://github.com/MiaoForge/coranto.git
cd coranto
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
cargo build --locked --workspace
```

Building the full workspace (`--workspace`) compiles `corantod` along with its
helper binaries (`coranto-mcp-stdio` and, on Linux, `coranto-landlock-exec`)
into `target/debug/` (or `target/release/` with `--release`).

## Launch Coranto

Start the local daemon pointing at the built frontend bundle:

```sh
./target/debug/corantod --static-dir frontend/dist
```

Open **`http://127.0.0.1:3737`** in your browser.

By default, `corantod` binds only to loopback (`127.0.0.1:3737`) and creates an
automatic same-origin session with strict `Host`/`Origin` and CSRF checks—no
extra login step is required on your local machine.

To automatically classify your own PRs and patch series under **Authored**
(我提交的), pass your GitHub login and/or email address:

```sh
./target/debug/corantod \
  --static-dir frontend/dist \
  --github-login your-github-handle \
  --mail-address you@example.com
```

See [Configuration & Data](configuration.md) for all flags and `CORANTO_*`
environment variables.

## Connect Your First Repository

### GitHub Repository

1. Open **Settings → Repositories** (设置 → 仓库接入).
2. Search for `owner/repo`, select the repository, and click **Add repository**
   (添加仓库).
3. Choose how Coranto should manage Git objects for this repository:
   - **Managed bare clone (default):** Coranto clones the default branch into
     `$XDG_DATA_HOME/coranto/repositories/<repo-id>/repository.git` (typically
     `~/.local/share/coranto/repositories/`). Worktrees share this object store
     and fetch PR commits (`refs/pull/<number>/head`) on demand.
   - **Existing local checkout:** Point Coranto at a local Git directory.
     Coranto reads from it without rewriting your checked-out branch.
   - **Metadata only:** Skip cloning initially (useful for very large
     repositories when you only want to triage PR lists first).
4. Return to the inbox, select the repository, and click any PR to load its
   discussion, checks, and diff.

> **Tip for large repositories (e.g., LLVM or Linux):** Set
> `CORANTO_GIT_REFERENCE=/path/to/local/clone` before starting `corantod` so
> the initial managed clone reuses local Git objects via
> `--reference-if-able --dissociate` without depending on the reference repo
> afterward.

### Mailing List

1. In **Settings → Repositories** (设置 → 仓库接入), add the local Git
   repository for the project.
2. Open **Settings → Subscriptions** (设置 → 订阅规则) and opt into a mailing
   list or configure a `lei` query.
3. Sync the subscription to pull patch series and threads into the unified
   inbox.

## Next Steps

- Learn the inbox filters, four-tab workspace, and shortcuts in
  [Review Workflows](workflows.md).
- Connect Codex or another local ACP provider in
  [Coding Agents & Ensemble](ai-agents.md).
- Run Coranto on a remote build server over SSH or as a desktop app in
  [Deployment & Access Modes](deployment.md).
