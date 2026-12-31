# Security & Safeguards

Coranto protects the review workflow and its outbound actions with the gates below.

## Optional full-access development

Starting the daemon with `CORANTO_WORKBENCH_FULL_ACCESS=1` grants **Workbench → Agent**
the daemon user's filesystem, command and local login access. Only enable this on a
trusted personal host. Every authenticated browser connected to that daemon, including
over SSH, can start such a session. A local tool can act outside Coranto, including
publishing directly without Coranto's outbound checks. Untrusted repository content
can influence the agent. Browser requests cannot enable this option.

This mode still strips sensitive environment variables from the child process. It
does not mask files in the user's home directory. Native providers may impose their
own restrictions. Unset the variable and restart the daemon to revoke the option.
Full-access threads have separate histories. Local self-review, PR and mailing list
sessions retain their normal sandbox and approval rules.

## Local Daemon & Browser Security

- **Loopback-only by default:** `corantod` binds to `127.0.0.1:3737` and
  refuses non-loopback addresses unless `--allow-non-loopback` is explicitly
  passed.
- **Strict `Host` and `Origin` checks:** Requests must carry a loopback `Host`
  (`127.0.0.1`, `localhost`, or `[::1]`) and a matching `Origin` (including
  port), preventing DNS rebinding and cross-port/cross-origin attacks.
  Additional origins are rejected unless explicitly listed with
  `--trusted-origin`.
- **Session cookies & CSRF:** Sessions use `HttpOnly; SameSite=Strict` cookies
  paired with an in-memory `X-Coranto-Csrf` header on state-changing requests.
  WebSocket connections close with code `1008` when a session expires.
- **Optional bootstrap secret (`AuthGate`):** Enabling `--bootstrap-secret`,
  `--require-bootstrap-secret`, or `--allow-non-loopback` requires a bootstrap
  token before a session cookie is issued. When auto-generated, the token is
  written to a `0600` file inside a `0700` directory and is never logged.
- **Least-privilege desktop shell:** `coranto-desktop` enables only Tauri's
  `core:default` capability and does not grant WebView filesystem, shell, or
  HTTP plugins.

## Worktree Isolation & OS Sandboxing

Every agent session, author iteration run, and confined build runs inside an
isolated detached Git worktree (`~/.coranto/wt/<repo>/<item-id>/`) with two
layers of protection:

1. **OS write confinement (fail-closed):** macOS uses Seatbelt via
   `/usr/bin/sandbox-exec`. Linux uses Bubblewrap
   (`bwrap`) or Landlock (`coranto-landlock-exec`) to confine writes to the
   target worktree and temporary directories, keeping `~/.coranto/` state
   (database, secrets, logs) and the rest of your home directory protected. If
   no supported backend is available, sandboxed execution refuses to
   start.
2. **Credential stripping:** Subprocesses launched for agents and sandboxed
   builds have sensitive environment variables stripped, including `GH_TOKEN`,
   `SSH_AUTH_SOCK`, `GPG_AGENT_INFO`, SMTP credentials/settings, and
   `CORANTO_*_SECRET` / `CORANTO_*_TOKEN` variables.

> **Important:** OS sandboxing isolates local files and credentials, but a
> local coding agent binary (`codex`, `omp`, `agy`, etc.) still communicates
> with its own model provider over the network using its own local login.
> Managed CMake/LLVM verification uses read-only sources and a writable output
> directory with networking disabled. On macOS, Seatbelt denies reads of known
> credential files, Coranto state and unrelated files under `/tmp`. Explicitly
> supplied inputs, the worktree and the scratch directory remain accessible.
> Other files are generally readable. Seatbelt does not provide Linux mount
> or PID namespaces.

## The Four Outbound & Agent Safeguards

Coranto enforces four non-bypassable gates in `corantod`:

1. **ACP permission interception:** Every tool/command request from an ACP
   agent is checked by the daemon. In-worktree reads, builds, and local
   verification are permitted; path escapes, `git push`, `git send-email`, and
   `git commit -S` are rejected.
2. **Trailer integrity guards:**
   - Agents are blocked from writing `Signed-off-by:` trailers (developer
     certification of origin must come from a human).
   - `Tested-by:` trailers require a matching, daemon-verified local build or
     test record on the exact revision being reviewed.
3. **Human confirmation with SHA-256 `approval_token`:** Every outbound email,
   patch series, or GitHub PR review first runs pre-send dry-run checks and
   displays the exact payload in a confirmation modal. Confirming issues a
   single-use `approval_token` bound to the SHA-256 hash of that exact
   payload; if anything changes, a new confirmation is required.
4. **Redacted audit log:** AI suggestions, Ensemble votes, human edits,
   dry-run snapshots, and delivery records are persisted in SQLite's
   `audit_log` with secrets and auth headers redacted.

## Managed Repository Protections

- Managed bare clones are created only from validated GitHub `owner/repo`
  identifiers, run with non-interactive Git auth and timeouts, and disable
  default push remotes.
- Credentials are never written into Git remote URLs, WebSocket events,
  structured logs, or error messages.
- Onboarding a repository never runs project build scripts or hooks
  automatically.
