# Finding a failed command after a successful review

[Issue #245](https://github.com/MiaoForge/coranto/issues/245) · Design study, not shipped UI

Keep the answer outside the disclosure. The important distinction is between a **turn**
(the answer succeeded) and an **attempt** (the first build failed). Opening the failed
attempt should cost two clicks, even after a follow-up.

## Shared review fixture

> Inspect the diff and read src/parser.rs. Build offline, fix the stale call, retry once
> and tell me what changed.

> Follow-up after reopening the session — Which command failed and why?

I ran the commands in a disposable Rust library with no dependencies. The diff added
`pub use parser::check;` to `src/lib.rs`. The parser defined `parse_v2` but called
`parse`. The first build produced E0425 and the second succeeded. The comparisons below
trace that sequence through source at the linked commits, not three live model sessions.
Parallel completion, cancellation, summary text and times are illustrative variants.
The surfaces are T3 web, OMP's interactive terminal and the Codex Rust TUI. Their native
events are not a guarantee about an ACP adapter.

| Review step | T3 Code · ddf2c512 | OMP · 0e29f2ba | Codex · cfbdbdcc |
| --- | --- | --- | --- |
| “Checking the parser” → answer | [Assistant rows][ta] render streaming Markdown separately from work groups. Intermediate assistant text can be a row of its own. | [Assistant blocks][oa] render Markdown as the message grows. Text before a tool and the response after it belong to the message sequence. No need to infer a special final phase. | [Streaming][cs] feeds Markdown cells. [Turn details][ct] use the final-answer phase when present so commentary can fold with activity. |
| Diff and read overlap | [Timeline logic][tl] groups active tool entries and builds turn rows. A group is a display choice, not proof of concurrency. | [Tool blocks][ot] track independent results. Consecutive [reads][or] can share a file list with worst status per row. A shell command is not another read. | [Groups][ct] summarize tools in the full-screen view. [Exploration][ce] can coalesce related reads and searches. Original cells survive in the transcript. |
| First build fails with long stderr | Open the [work group][tg], then the [entry][te]. Failure styling, compact output and fetched detail depend on the item payload. | Presenter chooses folded output. Ctrl+O changes transcript expansion. Native folding can override it per block. [Run output][ou] may already be truncated. | Open the activity group and inspect its command cells. The full transcript keeps output omitted from the summary. Expansion cannot recover bytes the backend dropped. |
| Retry or stop | A second call is separate from a provider retry notice. Logic also handles interrupted runs and cancelled items. | A new call gets another block. Sealing a missing or partial result marks it cancelled. | A retry is another command item. [Replay][cr] reconstructs available items, not a causal link between attempts. An interrupted turn does not establish an exit code. |
| Reasoning | [Grouped traces][tg] need visible reasoning entries. Active work can render without a trace. | Thinking blocks may fold, show headlines or be hidden. A headline derived from thinking is not necessarily a provider summary. No block means no such text. | [Replay][cr] separates summary from visibility-gated raw content. A nonempty summary can be transcript-only. Working status alone supplies no explanation. |
| Scroll up and reopen | [Follow][tf] and [position restore][tp] handle a moving list and correct estimated row heights. Restoring an anchor needs a remembered target. | [Fullscreen][of] stops following when scrolled back. [Branch replay][op] can start at a recent tail and load older entries on demand. | [Reading anchors][cm] survive history mutations. Replay rebuilds Markdown, reasoning and tool cells from thread items. |

For the follow-up, inspect the earlier call, not the latest green status. None of these
paths warrants promising the exact pixel position or every open disclosure after restart.
A provider can return just a title and status. Treat missing output as unavailable.

## Proposed Coranto transcript

In the existing agent sheet, follow the tail while the reader is at the bottom. During the
run show one open list and a transient “Working…” indicator. Insert parallel actions in
start order, then update each row in place even if the read finishes first. On completion
collapse unless the reader has opened a detail or scrolled back.

**You** · Inspect the diff, fix the build and retry.

<details>
<summary>Worked for 48s · 3 commands · 1 read · 1 edit · 1 failed attempt</summary>

💬 Checking the parser against the exported API.

<details>
<summary>›_ git diff --stat · Passed</summary>

`src/lib.rs | 1 +`

</details>

📄 Read `src/parser.rs`

<details>
<summary>›_ cargo build --offline · Failed · 12s</summary>

```text
cargo build --offline
error[E0425]: cannot find function `parse` in this scope
 --> src/parser.rs:2:18
  |
2 | pub fn check() { parse(); }
  |                  ^^^^^ not found in this scope
```

Diagnostic excerpt · exit 101

</details>

💭 Summary · The parser still calls the old API.

<details>
<summary>✎ Edited src/parser.rs · +1 −1</summary>

```diff
-pub fn check() { parse(); }
+pub fn check() { parse_v2(); }
```

</details>

<details>
<summary>›_ cargo build --offline · Passed · 19s</summary>

Exit 0 · Finished dev profile.

</details>
</details>

**Agent** · Updated the parser to call `parse_v2()`. The build now passes.

**You** · Which command failed and why?

**Agent** · The first `cargo build --offline` failed because `parse()` was undefined
(E0425). [Show failed attempt](#proposed-coranto-transcript)

In the app, that link would reveal only the referenced row. Enter or Space toggles the
focused disclosure. Preserve the top visible row and its offset across incoming chunks,
expansion and Markdown reflow. Offer “Jump to latest” to resume following. A cancelled
retry stays cancelled, with partial output labeled. Never promote unfinished prose to a
successful answer. Omit the summary row unless explicitly supplied for display.

## What can ship independently?

- **Existing UI data.** [History][history] already folds activity and highlights failures.
  Use [run snapshots][dto] to keep the response visible, compute elapsed time from both
  endpoints, count recorded rows and retain a scroll anchor per run. Show old runs as
  recorded. Missing endpoints or activity are unknown. Do not parse prose into phases.
- **Daemon work.** The [ACP parser][parser] sees IDs, command hints, status, some exit
  codes and classified diagnostics. The [coordinator][coord] merges known IDs into at
  most 128 activity strings, reduces titles to safe names and replaces thought text with
  “Analyzing…”. The browser cannot recover call IDs, exact command, stderr, diff,
  per-call timing, unambiguous retry relationships or interleaved prose from that array.
- **Provider work.** Request optional typed read/edit targets, patches, separate safe
  summaries, message phases and stable replay IDs. Without phases keep one response.
  Without reliable IDs never merge repeated commands by title. Preserve the current
  diagnostic boundary. Only expose bounded, sanitized, explicitly displayable details.
  Mark omissions and truncation. Never persist raw terminal streams or private thoughts.
- **Restore contract.** In corantod transactionally persist ordered events per session
  and run with a monotonic sequence. Upsert calls by run and call ID, preserving first
  position. Deduplicate chunks by source event ID, not text. Return a snapshot with its
  watermark, then stream later sequence numbers. On a gap reload the snapshot. Without
  upstream replay identity replace from authoritative state instead of appending replay.
  Use the same typed projection for both review protocols and all access modes.

Acceptance check — finish the read before the diff, expand E0425, stream a long retry,
disconnect and replay the last update twice. Expect three commands, one failure, one
answer and no scroll jump. Reopen, ask the follow-up and check its link still selects
attempt one. Repeat without summary or terminal data and with a cancelled retry.

[ta]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/web/src/components/chat/TimelineAssistantRows.tsx
[tl]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/web/src/components/chat/MessagesTimeline.logic.ts
[tg]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/web/src/components/chat/TimelineWorkGroupRows.tsx
[te]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/web/src/components/chat/TimelineWorkEntryRow.tsx
[tf]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/web/src/components/chat/useTimelineFollow.ts
[tp]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/web/src/components/chat/useTimelinePositionRestore.ts
[oa]: https://github.com/can1357/oh-my-pi/blob/0e29f2ba758973d9b3bf8f7c7876f8d6711798a7/packages/coding-agent/src/ui/transcript/messages/assistant-message.tsx
[ot]: https://github.com/can1357/oh-my-pi/blob/0e29f2ba758973d9b3bf8f7c7876f8d6711798a7/packages/coding-agent/src/ui/transcript/tool-block.tsx
[or]: https://github.com/can1357/oh-my-pi/blob/0e29f2ba758973d9b3bf8f7c7876f8d6711798a7/packages/coding-agent/src/ui/transcript/read-group.tsx
[ou]: https://github.com/can1357/oh-my-pi/blob/0e29f2ba758973d9b3bf8f7c7876f8d6711798a7/packages/coding-agent/src/ui/tools/run.tsx
[of]: https://github.com/can1357/oh-my-pi/blob/0e29f2ba758973d9b3bf8f7c7876f8d6711798a7/packages/tui/src/term/backend.ts
[op]: https://github.com/can1357/oh-my-pi/blob/0e29f2ba758973d9b3bf8f7c7876f8d6711798a7/packages/coding-agent/src/session/transcript/transcript-entry.ts
[cs]: https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/streaming/controller.rs
[ct]: https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/transcript_view/turn_details.rs
[ce]: https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/thread_transcript/exploration_groups.rs
[cr]: https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/thread_transcript.rs
[cm]: https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/tui/src/transcript_view/mutations.rs
[history]: https://github.com/MiaoForge/coranto/blob/5cd170196f6b3aea4b01e10f792deca677de7c7d/frontend/src/components/AgentHistory.tsx
[dto]: https://github.com/MiaoForge/coranto/blob/5cd170196f6b3aea4b01e10f792deca677de7c7d/frontend/src/generated/AgentRunDto.ts
[parser]: https://github.com/MiaoForge/coranto/blob/5cd170196f6b3aea4b01e10f792deca677de7c7d/crates/coranto-acp/src/protocol.rs
[coord]: https://github.com/MiaoForge/coranto/blob/5cd170196f6b3aea4b01e10f792deca677de7c7d/crates/coranto-mcp/src/coordinator.rs
