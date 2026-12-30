# Coding Agents & Multi-Agent Ensemble

Coranto orchestrates locally installed, locally authenticated Coding Agents
over the **Agent Client Protocol (ACP)** (stdio JSON-RPC 2.0) and **Coranto
MCP**. You do not configure cloud API keys inside Coranto; each provider uses
its own local login on the daemon host.

> **Privacy & sandbox note:** Running a local coding agent still sends prompts
> and code context to that provider's configured model backend. Locally,
> Coranto confines agent execution to an isolated worktree using Linux `bwrap`
> or Landlock and strips local credentials from the subprocess environment.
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

Completed turns are stored in SQLite per item and revision. Follow-up messages
resume the provider's session when supported, or replay bounded conversation
history otherwise.

## Subscription limits and tokens

Open **Settings → Agent usage (Agent 用量)** or the chart button in the agent bar.
The environment is the connected daemon, including when using an SSH tunnel. Opening
the page does not contact providers or scan their history.

- **Limits (订阅额度)** — choose Codex or Antigravity and click **查询额度**. This
  runs the signed-in CLI on the daemon host and can contact the provider. Refresh
  manually after switching accounts. Windows are separate, and readings older than
  five minutes or past their reset need a refresh. Codex shows a shortened account
  fingerprint when available. Antigravity can omit account identity. Pi and OMP
  have no supported subscription probe.
- **Tokens (Token 统计)** — **读取会话** reads completed Coranto single-agent runs.
  Only adapters reporting per-call ACP `token_usage` contribute. Context occupancy and
  cumulative updates are excluded. Each row is attributed to its Coranto turn.
- Select a native tool and click **读取本地历史** to include work outside Coranto.
  This reads Codex rollout JSONL, Pi or OMP session JSONL, or Antigravity conversation
  SQLite metadata. The daemon caches a bounded summary in SQLite with opaque session
  identifiers, model names, timestamps, counts and available prices. Refresh replaces
  the snapshot. Native history and ACP observations are separate views of potentially
  overlapping calls. History belongs to the selected data directory and can span logins.
- Select the last 24 hours or 7, 30 or 90 local calendar days. Expand a model to see
  sessions and optionally supply USD rates per million tokens for this view. Input
  includes cache reads and writes. Output includes reasoning. Estimates and savings
  do not indicate the amount charged for a subscription.

The default native roots are `~/.codex/{sessions,archived_sessions}`,
`~/.pi/agent/sessions`, `~/.omp/agent/sessions` and
`~/.gemini/{antigravity-cli,antigravity}/conversations`. Absolute overrides include
`CODEX_HOME`, `PI_CODING_AGENT_DIR`, `PI_CODING_AGENT_SESSION_DIR`, `OMP_AGENT_DIR`
and `ANTIGRAVITY_DATA_DIR`. Scans are capped at 10,000 observations per view and
256 MiB of JSONL per scan. Missing counters, unsupported formats, provider retention
and interrupted runs can leave gaps. A partial result is not a complete billing record.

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
3. Coranto enforces fail-closed OS sandboxing (`bwrap` or Landlock),
   intercepts ACP permission requests, and runs local verification commands
   before presenting the resulting diff for your review.
4. Agents are blocked from adding `Signed-off-by:` trailers or unverified
   `Tested-by:` trailers, and can never push branches or send mail.

## Requirements & Limitations

- **Linux sandboxing required:** Agent sessions, author iteration, and
  confined builds require Linux with Bubblewrap (`bwrap`) or Landlock
  (`coranto-landlock-exec`). If neither backend is available, Coranto fails
  closed and refuses to run the agent.
- **Bubblewrap-only features:** Managed CMake/LLVM verification builds
  (`verify_cmake`) require `bwrap` for network-isolated read-only source
  mounts.
- **Optional feature:** You can inspect diffs, run manual builds in the
  worktree, and draft/publish reviews without installing any AI provider.
