# Subscription limits and processed tokens

[Issue #247](https://github.com/MiaoForge/coranto/issues/247) · Source study and proposal

Before a review, show the provider's last reported allowance and reset time. After a
review, show model activity attributed to that session. A million processed tokens tells
us nothing about the percentage of a subscription left.

## What feeds T3 Code

This traces the native integrations at [ddf2c512][guide], excluding separately configured
HTTP hubs. All links pin the inspected source. No account was queried.

| Metric | Codex | Antigravity | Pi |
| --- | --- | --- | --- |
| Limits source | Native app-server [account/rateLimits/read][probe] and [account/rateLimits/updated][adapter]. | Native [agy usage --json][agy] with Google sign-in, CLI 1.5.22 or newer. | [Pi reader][pi] supplies history. No native subscription probe found in this driver. A model name does not identify a subscription. |
| Windows and reset | [Mapper][limits] takes the main codex snapshot, excluding other limit IDs. Remaining is 100 minus clamped used percent. Convert epoch seconds to ISO. Duration determines the label. Absent durations use plan defaults, typically 5h and weekly for paid plans, monthly primary for Free/Go. Individual monthly credits can be separate. | Each bucket keeps its ID and family (Gemini or Claude/GPT), with 5h and weekly windows. Multiply remaining fraction by 100. Omit epoch reset times for untouched buckets. Managed accounts may return guidance instead of numbers. | No inferred windows or countdown. |
| Tokens source | [Local rollout records][cx] with model from context. Identified request ledger preferred over legacy token_count snapshots. | [Read-only conversation SQLite scan][db] decodes usage from trajectory blobs, including retry usage. This is a version-sensitive local format. | [Local JSONL][pi] session header and usage-bearing entries. Response model takes precedence. Unattributed auxiliary work goes to Tools/summaries. |
| Input split | Subtract cached input and cache writes from inclusive input. Missing optional cache counters default to zero in this reader. | Fields 2, 5 and 4 are respectively uncached input, cache read and creation. | input, cacheRead and cacheWrite are disjoint. cacheWrite1h is part of writes. |
| Output split | reasoning_output_tokens is part of output_tokens. | Output is max(field 3, field 9 + field 10). Reasoning is field 9 capped at output. | reasoning is capped at output, not added to it. |
| Replay identity | Session and response ID for identified requests. Copied fork history seeds the baseline without spending again. | Usage identifiers from fields 11, 12 and 7 help reconcile overlapping records. Missing identity limits certainty. | Entry ID, timestamp and model together let copied fork entries match without relying on a short ID alone. |

**Protocol boundary.** None of these history scans or quota probes requires an ACP
extension. [Stable ACP v1][acp] `usage_update` describes current context used and size,
plus optional cumulative cost. Context occupancy can fall after compaction. It is neither
processed traffic nor a subscription window. [Draft v1][draft] adds per-call
`token_usage` and replacement `cumulativeUsage` snapshots that can include children and
background work. Do not derive turn usage by subtracting those snapshots, or add child
totals again. Treat provider-specific metadata as unsupported until explicitly mapped.

### Refresh and account boundaries

The [web page][page] requests automatic refresh when showing Limits with connected
environments. The [client][refresh] coalesces in-flight requests per environment and
applies a five-minute cooldown to automatic refreshes. This is not a polling guarantee.
Manual refresh can queue behind an automatic read. Codex partial notifications preserve
omitted fields. A failed Antigravity probe can preserve a prior good reading. The
[CLI][guide] reads cached limits without triggering a refresh.

[Account grouping][pool] uses driver and normalized email, falling back to a credential
fingerprint when available. Workspaces split the key. A missing workspace can join a
single known workspace, not an ambiguous set. Keep unidentified accounts separate.
Antigravity can appear once per environment even for the same Google login. Within one
model pool, an exhausted weekly limit can still block work after the short window resets.

### From requests to the Tokens chart

1. Select environments and hide unwanted providers in [Usage][page]. Access to local
   history is opt-in per agent. The [server][service] uses cached scans, resumes eligible
   growing files and reconciles duplicate records. A rewritten file needs a new scan.
   [Merging][merge] also recognizes shared physical sources across environments using
   physical IDs or fingerprints including host, provider, resolved home and volume.
   Two distinct histories on one subscription both count.
2. [Time selection][time] uses a rolling 24 hours ending at the current minute with
   hourly buckets. The 7, 30 and 90 day ranges include today and the preceding 6, 29
   or 89 calendar days in the selected time zone. [Aggregation][agg] filters timestamps
   and accumulates by day or hour, provider and model. Merge corresponding buckets for
   trends and sum each model across the range for the breakdown. A session can span
   midnight and change models. Do not assign it all to the last model or closing day.
3. [Pricing][price] applies rates to uncached input, cache reads, writes by duration and
   output. Estimated cache savings equal reads × (regular input rate − read rate).
   A provider cost can be known even when savings are unknown. The page reports the
   excluded share of unpriced records. [Savings labels][labels] distinguish an amount,
   an amount marked partial and “Unavailable”. Keep unpriced tokens in the chart.
   An API-equivalent estimate is not a subscription charge.

### Why a resume must not add the previous turn

The [live Codex accumulator][live] compares thread totals against a baseline for the
active turn. With no baseline or regressed counters it uses the latest response. A
finished turn can seed the baseline on resume. A stale lower total from another turn
after activity is ignored. This is a main-agent measure and can be partial or unavailable.

The historical path is separate. [Identified requests][cx] take precedence while the
ledger is active. Legacy snapshots validate the last request against cumulative counters,
ignore unchanged snapshots and skip zero-component context markers. Do not sum historical
records and live previews. Without an identity or trustworthy baseline, identical counts
alone cannot distinguish a duplicate from two equal-sized requests.

## Coranto proposal with synthetic session S

Use the [same disjoint buckets][merge] for every model. Processed tokens equal uncached
input + reads + writes + reasoning + other output. Other output equals inclusive output
minus reasoning. These example values assume a Codex-like inclusive input counter.

| Session S · UTC | Model | Input incl. cache | Uncached | Read | Write | Reasoning | Other output | Added | Running |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dec 28 23:58 · turn 1 · r1 | A | 1,000 | 300 | 600 | 100 | 40 | 160 | 1,200 | 1,200 |
| Dec 29 00:02 · turn 2 · r2 | B | 500 | 150 | 300 | 50 | 20 | 80 | 600 | 1,800 |
| Resume turn 2 · r2 replay | B | 500 | 150 | 300 | 50 | 20 | 80 | 0 | 1,800 |
| Dec 29 00:04 · turn 2 · r3 | B | 200 | 100 | 100 | 0 | 10 | 40 | 250 | 2,050 |

The replay matches the stored request key. The restored cumulative snapshot of 1,800
also adds nothing. Turn 2 contributes 850. Model A contributes 1,200 on Dec 28 and B
contributes 850 on Dec 29. Across both days the check is
**550 + 1,000 + 150 + 70 + 280 = 2,050**. Of 1,700 input tokens, 1,000 were cache
reads (58.8%). If B lacks prices, show all 2,050 tokens and price only A. At synthetic
input and read rates of $3 and $1 per million, display **$0.0012 saved (partial)** for A.

### What the reviewer sees

| State | Limits before review | Tokens after review |
| --- | --- | --- |
| Fresh | Account A · 5h 32% left · resets 14:20 UTC · Weekly 61% left · resets Jan 2 08:00 UTC | S · 2,050 processed · 1,000 cache reads · expand for A and B |
| Unsupported | Pi · Subscription limits unavailable | Show observed usage independently |
| Refresh failed | Last known 32% · checked 12:10 UTC · stale · Retry | Show last successful scan time and flag incomplete coverage |
| Reset passed offline | Reset time passed · refresh required | Keep recorded usage unchanged |
| No history access | Keep independent authorized readings | History access off · no estimate |

[Coranto's parser][parser] currently lacks these typed usage events. Add optional
capabilities to the shared ACP client and separate read-only provider readers in corantod.
Prefer negotiated events for activity. Require explicit access for local history and native
quota reads. Keep credentials out of the worktree, agent process, browser and usage store.

- Key quota observations by daemon environment, provider instance, opaque account,
  workspace, family and window. Store checked time separately from the last good sample.
  Mark stale after a failed refresh or expired freshness interval. Never assume a refill.
- Key usage by canonical source, session and request ID. Persist normalized counts,
  model, time, turn when known and provenance with the scan cursor in one transaction.
  Replace previews with matching durable records. Keep cumulative-only readings separate.
  A reset starts a new baseline. Mark missing splits unknown and preserve inclusive totals.
- Expose the same typed results to browser, SSH and desktop. Drill down from a model to
  sessions only when attribution exists. Keep an unattributed bucket. Confirm that replay
  twice, switching models and selecting a second view of the same source all leave S at
  2,050. A distinct source should add usage even if it shares the quota account.

[guide]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/docs/user/usage.md
[probe]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/provider/CodexProvider.ts
[adapter]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/orchestration-v2/Adapters/CodexAdapter.ts
[limits]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/provider/codexUsageLimits.ts
[agy]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/provider/antigravityUsageLimits.ts
[pi]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/packages/provider-pi/src/server/usage.ts
[cx]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/provider/Drivers/codexUsage.ts
[db]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/provider/Drivers/antigravityUsageReader.ts
[acp]: https://github.com/agentclientprotocol/agent-client-protocol/blob/507bb6e52d209f2e923ac27493478d4661b2fb1b/schema/v1/schema.json
[draft]: https://github.com/agentclientprotocol/agent-client-protocol/blob/507bb6e52d209f2e923ac27493478d4661b2fb1b/docs/protocol/v1/draft/prompt-turn.mdx
[page]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/web/src/components/usage/UsagePage.tsx
[refresh]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/packages/client-runtime/src/state/usage.ts
[pool]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/packages/shared/src/usageLimits.ts
[service]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/usage/UsageService.ts
[merge]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/packages/shared/src/usageMerge.ts
[time]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/packages/shared/src/usageFormat.ts
[agg]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/usage/usageAggregation.ts
[price]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/usage/usagePricing.ts
[labels]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/packages/shared/src/usageFormatCopy.ts
[live]: https://github.com/pingdotgg/t3code/blob/ddf2c5122fb7b20db1b64570010676e9a8400787/apps/server/src/provider/CodexTurnTokenUsage.ts
[parser]: https://github.com/MiaoForge/coranto/blob/5cd170196f6b3aea4b01e10f792deca677de7c7d/crates/coranto-acp/src/protocol.rs
