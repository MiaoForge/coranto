# Coranto v0.1.4

Spot unread pull request discussions and commits at a glance, see GitHub label
colors immediately on synced queues, and personalize the workbench with cached
repository icons, Material file icons and custom font sizes.

## Track unread activity and label colors

Coranto now tracks your read state per inbox item in SQLite. Pull requests and
mailing-list threads in your personal queue highlight unread activity with
badges distinguishing new discussions from new commits, and the discussion view
marks messages posted since your previous visit. You can filter the queue to
unread items, toggle read or unread manually, and jump straight to active
threads from a collapsible floating alert in the bottom-right corner.

Pull request listings and detail fetches now capture GitHub label colors
alongside review and thread counts, so label pills render in their repository
colors without opening the label picker first.
[#283](https://github.com/MiaoForge/coranto/pull/283)

## Repository and file icons

`corantod` now resolves GitHub repository owners to cached avatar images shared
across browser and desktop clients, refreshing them in the background after
seven days and retaining the last image offline. You can also upload or reset a
custom repository icon in **Settings → Repositories**.
[#282](https://github.com/MiaoForge/coranto/pull/282)

The workbench, review views and chat file links now use bundled Material Icon
Theme icons by default, including mappings for LLVM files. Switch between
Material, Coranto Classic and no icons in **Settings → General**.
[#281](https://github.com/MiaoForge/coranto/pull/281)

## Typography and navigation polish

Customize interface and code font sizes in pixels (including diffs) with a live
preview in **Settings → General**. The desktop app persists font sizes alongside
font families in `fonts.json` across restarts and upgrades.
[#279](https://github.com/MiaoForge/coranto/pull/279)

General settings entries now open **General** by default while section shortcuts
keep their targets, and the workbench opens **Files** and restores the active
editor tab with its unsaved draft, cursor position and undo history for each
checkout.
[#280](https://github.com/MiaoForge/coranto/pull/280)

## Engineering

Workspace and desktop manifests now configure Clippy lints (`all`, `dbg_macro`,
`todo`, `unimplemented`) as errors by default across all crates.
[#284](https://github.com/MiaoForge/coranto/pull/284)

## Upgrade and installation

Supported Linux desktops running v0.1.3 can upgrade automatically via **Settings
→ General → Check for updates** and **Install and restart**. Coranto verifies
the checksum signature and backs up your database before installing.

For manual installation, download the Linux x86_64 package and `SHA256SUMS` from
this release and run `sha256sum --check --ignore-missing SHA256SUMS`:

- **Desktop** — Install the DEB or RPM with your package manager, or run
  `chmod +x coranto-v0.1.4-linux-x86_64.AppImage` and open the AppImage.
- **Server** — Extract `coranto-server-v0.1.4-linux-x86_64.tar.gz`, enter the
  extracted directory and run `PATH="$PWD:$PATH" ./corantod --static-dir dist`.
  Open http://127.0.0.1:3737 locally or through SSH port forwarding.
