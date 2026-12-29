# Coranto v0.1.0

Coranto brings GitHub pull requests and mailing list patches into one local review
workspace. Inspect diffs, run builds in separate worktrees, and edit agent suggestions
before approving outgoing reviews.

## Linux x86_64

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
