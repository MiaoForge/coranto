# Coding Agents & Multi-Agent Ensemble

Coranto orchestrates locally installed, locally authenticated Coding Agents
over the **Agent Client Protocol (ACP)** (stdio JSON-RPC 2.0) and **Coranto
MCP**. You do not configure cloud API keys inside Coranto; each provider uses
its own local login on the daemon host.

> **Privacy & sandbox note:** Running a local coding agent still sends prompts
> and code context to that provider's configured model backend. Locally,
> Coranto confines agent execution to an isolated worktree using macOS Seatbelt, Linux
> Bubblewrap or Landlock and strips local credentials from the subprocess environment.
> See [Security & Safeguards](security.md).

## Supported Local Providers

`corantod` concurrently probes the daemon's `PATH` for the following ACP
providers:

| Provider | Executable(s) | Setup Notes |
| --- | --- | --- |
| `codex` | `codex` and `codex-acp` | Install both globally and sign in with `codex login` (see below) |
| `omp` | `omp` | Must be installed and signed in locally on the daemon's `PATH` |
| `agy` | `agy` | Must be installed and signed in locally on the daemon's `PATH` |
| `generic_acp` | Configured via `--generic-acp-bin <path>` or `CORANTO_GENERIC_ACP_BIN` | Any compatible stdio ACP adapter binary |

### Setting up Codex

Install both the Codex CLI and its ACP adapter on the daemon host, then sign
in:

```sh
npm install -g @openai/codex @agentclientprotocol/codex-acp
codex login
codex login status
codex-acp --version
```

Both `codex` and `codex-acp` must be discoverable on the daemon's `PATH`
before starting `corantod`.

## Single-Agent Review Sessions

1. Open a PR or patch series and select **Ask Agent** (问 Agent).
2. Choose an available provider and ask a question—for example:
   > Review this PR. Can you reproduce the bug on the target branch and show
   > which test covers the fix?
3. Coranto prepares the isolated worktree, launches the agent inside the OS
   sandbox, and streams public replies, tool activity and build progress.
4. Click any structured finding to jump to its `file:line` in **Changes**,
   ask follow-up questions, or click **Adopt to draft** (采纳到草稿) to turn a
   suggestion into an editable review comment.

**Activity (运行过程)** opens during a run. Expand an action to inspect its safe
operation name, elapsed time, exit code and classified diagnostic when available.
Retries stay separate. The failed count remains visible when the turn folds.
Open linked verification logs for build evidence. Raw arguments, terminal streams
and private thoughts are excluded. Scroll up to pause following, then select
**Jump to latest (跳至最新)** to resume. Older turns retain their original labels.

The daemon keeps completed turns in `~/.coranto/coranto.db` by item and revision.
For Codex and OMP it also saves private JSONL snapshots under
`~/.coranto/agents/<provider>/sessions/`. With a custom database location the
daemon uses its configured state directory. Treat these files as private conversation
history. They can contain source code and tool output.

A follow-up restores a copy into a fresh sandbox for the same provider and working
directory. The original snapshot remains available to other branches of the conversation.
Coranto falls back to bounded conversation replay if native resume is unavailable.
On startup it imports remaining temporary sessions referenced by this database.
It does not import unrelated CLI conversations, login files or configuration.

## AI usage

Open **Settings → AI usage**, click the chart in the composer or type `/usage`.
The environment is the connected daemon, including when using an SSH tunnel.

- **Limits** shows the last saved readings first. Startup only reads local data.
  Opening Limits or expanding chat checks for missing or five-minute-old readings
  using the signed-in CLI on the daemon host. Chat only checks its selected provider.
  A visible window reset or an agent completion received by a connected client also
  triggers a check. These checks can contact the provider. Concurrent clients share
  probes. After a failure the last reading is marked stale and automatic retries
  wait one minute. Choose **Refresh** after switching accounts to bypass the cooldown.
  Codex shows a shortened account fingerprint when available. Antigravity can omit
  account identity. Pi and OMP have no supported subscription probe.
- **Tokens** reads Coranto single-agent runs from SQLite. The daemon uses the
  isolated Codex or OMP ledger when it covers all per-call ACP counters, including
  anonymous calls. Otherwise it keeps the ACP counters. It excludes earlier turns, repeated
  events, context occupancy and cumulative updates. Neither view scans local tool
  history or includes calls from other applications.
- Select the last 24 hours or 7, 30 or 90 local calendar days. Select a model to see
  sessions or group by day. Input includes cache reads and writes. Output includes reasoning.
- **Cost** uses the same observations. It prefers reported amounts and otherwise
  estimates standard API costs for known models using a bundled subset of T3 Code’s
  LiteLLM rate snapshot from December 2026. Speed, context tiers and cache TTL are
  unavailable. Select a model to override USD rates per million tokens in this browser.
  Reset restores the default. Missing prices are excluded and an asterisk marks partial
  amounts. Estimates and savings do not indicate the amount charged for a subscription.

The view includes up to 10,000 observations. Snapshot processing is bounded to
256 MiB per turn. Missing counters and interrupted runs can leave gaps.

## Multi-Agent Ensemble Reviews

To cross-check a change with multiple independent agents:

1. In the **Changes** tab, open **Ensemble Review** (聚合评审) and select two
   or more local providers.
2. Coranto fans out the review concurrently and collects structured findings
   through Coranto MCP (`coranto-mcp-stdio`).
3. Findings are clustered spatially by `(file, hunk, ±3 lines)`:
   - **Consensus:** Multiple providers flagged the same region.
   - **Disagreement:** Providers differed on severity or assessment.
   - **Partial / truncated results:** If a provider timed out, failed, or only
     inspected a truncated diff, Coranto displays that explicitly alongside
     the results rather than hiding it.
4. Adopt any individual finding into your Reply draft with one click (and
   revert it if you change your mind).

## Author Iteration Loop

When you are the author of a PR or patch series and have collected reviewer
comments:

1. Select the feedback items you want to address in the **Author Feedback
   Checklist**.
2. Start an author iteration run inside the item's isolated worktree.
3. Coranto enforces fail-closed OS sandboxing (Seatbelt, Bubblewrap or Landlock),
   intercepts ACP permission requests, and runs local verification commands
   before presenting the resulting diff for your review.
4. Agents are blocked from adding `Signed-off-by:` trailers or unverified
   `Tested-by:` trailers, and can never push branches or send mail.

## Requirements & Limitations

- Agent sessions, author iteration and confined builds require a working sandbox.
  Coranto uses [Seatbelt on macOS](deployment.md#macos) or Bubblewrap and Landlock
  on Linux. Managed CMake verification requires Seatbelt or Bubblewrap.
- **Optional feature:** You can inspect diffs, run manual builds in the
  worktree, and draft/publish reviews without installing any AI provider.
