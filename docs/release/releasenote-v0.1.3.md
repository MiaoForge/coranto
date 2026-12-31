# Coranto v0.1.3

Chat with an agent in your current checkout, choose a default model for new
conversations, and find your drafts in the personal inbox. This release also
adds signed updates for supported Linux desktops.

## Work with an agent in your checkout

Open **Workbench → AI** on a branch or worktree, even with a clean checkout.
Ask about the code, request edits or review local changes. Save editor changes
first so the agent sees them. Use **+** to attach a selection, diff or terminal
output. Click a file reference in a reply to jump to the cited line and column.

Workbench chat can edit the current checkout. Review edits under **Changes**.
For an independent review, use **Self review** to create an isolated snapshot.
Full access remains off by default.
[Workbench guide](https://github.com/MiaoForge/coranto/blob/v0.1.3/docs/ai-agents.md#workbench-chat) · [#273](https://github.com/MiaoForge/coranto/pull/273)

## Choose a provider

Open **Settings → AI providers** to inspect local adapters, disable unused ones
and set the default provider, model and reasoning level. **Test connection**
sends a short message and may consume quota. Existing conversations retain
their selections.

AGY now starts without unsupported flags. Isolated OMP sessions can read local
model definitions. Models that require credentials held only by the interactive
CLI may still be missing. [#276](https://github.com/MiaoForge/coranto/pull/276)

## Find your pull requests

Coranto now opens the personal inbox. When your page includes drafts, your
ready PRs appear first. Collapse either group to focus on the other. Coranto
remembers your choice and expands a group when you navigate to a PR inside it.
The full inbox keeps your selected sort order across all PRs. Rows and filters
use cached GitHub label colors.
[#274](https://github.com/MiaoForge/coranto/pull/274) · [#277](https://github.com/MiaoForge/coranto/pull/277)

## Upgrade and installation

**Upgrading from v0.1.2 or earlier requires a manual installation.** Download
the Linux x86_64 package and `SHA256SUMS` from this release. In the download
directory run `sha256sum --check --ignore-missing SHA256SUMS`.

- **Desktop** — Install the DEB or RPM with your package manager, or run
  `chmod +x coranto-v0.1.3-linux-x86_64.AppImage` and open the AppImage.
- **Server** — Extract `coranto-server-v0.1.3-linux-x86_64.tar.gz`, enter the
  extracted directory and run `PATH="$PWD:$PATH" ./corantod --static-dir dist`.
  Open http://127.0.0.1:3737 locally or through SSH port forwarding.

Starting with v0.1.3, Coranto checks for stable releases at startup and every
six hours by default. A sidebar badge signals an available update. Supported
Linux desktops check the signature on the checksum file and the package digest
before installation. Save files, finish jobs and close terminals before choosing
**Install and restart**. Coranto backs up the database before installing.
Browser and SSH users can open the release page from **Settings → General**.
[Update guide](https://github.com/MiaoForge/coranto/blob/v0.1.3/docs/deployment.md#software-updates) · [#272](https://github.com/MiaoForge/coranto/pull/272)
