# Coranto v0.1.0

Coranto’s first Linux release brings GitHub pull requests and mailing list patches
into one review workspace. You can read a change, reproduce a problem in an isolated
checkout and turn the result into an inline review without leaving the workspace.

## What you can do in this release

### Find the changes that need your attention

- **GitHub inbox.** Filter by author or label, jump to a PR by number, or use
  **Related to me** to group your own PRs, review requests and discussions you
  joined. Browse large repositories a page at a time. Coranto fetches the diff
  when you open a PR and missing commits when you prepare its worktree.
  [#208](https://github.com/MiaoForge/coranto/pull/208) · [#237](https://github.com/MiaoForge/coranto/pull/237)
- **Mailing lists.** Subscribe to a list, compare revisions of a patch series with
  `range-diff` and reply directly from the relevant lines. Plain-text replies
  preserve recipients, threading headers and quoted context. You need `lei` and
  `b4` for this workflow and `git send-email` for delivery.

### Review and reply in context

- Follow a discussion into a unified or side-by-side diff. Wrap long lines, mark
  files as viewed and use the floating editor to write a comment while keeping
  the code in view. Preview Markdown and either post a standalone comment or
  submit a summary and inline threads together.
  [#221](https://github.com/MiaoForge/coranto/pull/221) · [#229](https://github.com/MiaoForge/coranto/pull/229) · [#231](https://github.com/MiaoForge/coranto/pull/231)
- Resume a local agent conversation, ask follow-up questions and jump from a
  finding to the affected lines. Suggestions follow the active conversation.
  Edit one in a draft and compare it with the final published comment. Outgoing
  reviews and email require your confirmation.
  [#226](https://github.com/MiaoForge/coranto/pull/226) · [#230](https://github.com/MiaoForge/coranto/pull/230) · [#232](https://github.com/MiaoForge/coranto/pull/232)

### Reproduce findings before sending a review

- Run a build recipe or let an agent plan a build against the PR or its merge
  with the target branch. Follow the logs and see which revision produced the
  result. [#238](https://github.com/MiaoForge/coranto/pull/238) · [#239](https://github.com/MiaoForge/coranto/pull/239)
- Keep separate worktrees while sharing Git objects and supported compiler caches.
  Inspect project storage and reclaim space from unused worktrees and build outputs.
  [#243](https://github.com/MiaoForge/coranto/pull/243)

## Requirements and limitations

This first release supports Linux x86_64. Agent sessions and sandboxed builds need
Bubblewrap or Landlock. Managed CMake builds require Bubblewrap. Configure an ACP
provider separately for agent reviews. Local agents may send code to their model
provider. See the [first review guide](https://github.com/MiaoForge/coranto/blob/v0.1.0/README.md#your-first-review).

## Installation

Packages are built on Ubuntu 24.04 and are unsigned. Download the package you need
and `SHA256SUMS` from the same release. From the download directory, check the file
for corruption with `sha256sum --check --ignore-missing SHA256SUMS`.

- **Desktop** — Install the `.deb` or `.rpm` with your distribution's package manager,
  or run `chmod +x coranto-v0.1.0-linux-x86_64.AppImage` and launch the AppImage.
- **Server** — For browser access, unpack the server archive and run the following
  commands on the machine hosting your repositories.

```sh
tar -xzf coranto-server-v0.1.0-linux-x86_64.tar.gz
cd coranto-server-v0.1.0-linux-x86_64
export PATH="$PWD:$PATH"
./corantod --static-dir dist
```

Open http://127.0.0.1:3737 locally or use SSH port forwarding for a remote host.
See `deployment.md` inside the archive for connection options. Install Git and
authenticate the GitHub CLI for GitHub workflows. Agent providers and project
build tools must be available on the host.
