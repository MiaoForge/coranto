# Refresh the Codex review gate

In **Actions → Codex review → Run workflow**, select `main`, check `all_open` and
leave the other fields empty. The equivalent GitHub CLI command is

```sh
gh workflow run codex-review.yml --ref main -f all_open=true
```

This reads live summaries and review threads for open PRs, including stacked PRs.
It can update commit statuses and unblock native auto-merge. It cannot resolve
threads or request another Codex review. The refresh matrix runs up to six jobs
at once and supports up to GitHub's limit of 256 open PRs per run.

For single-PR reconciliation, leave `all_open` off and supply a PR number instead.
This path can resolve eligible bot threads. Only supply `confirmed_head` and
`confirmed_comments` for fixes you have checked on that exact revision.

## Automatic updates

CI requests and Codex summary changes trigger reconciliation. Review activity
signals a separate workflow on the default branch. It reads PR associations from
GitHub and never consumes PR artifacts. Closing or retargeting a PR refreshes all
open PRs because the trunk of a stack can change.

GitHub exposes thread resolution and reopening through the
[`pull_request_review_thread` webhook](https://docs.github.com/en/webhooks/webhook-events-and-payloads#pull_request_review_thread).
For immediate updates, a trusted webhook receiver must validate the delivery and
forward the action and PR number to the same repository through
[`repository_dispatch`](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#repository_dispatch).
For example, a receiver handling PR 42 can send the following JSON.

```json
{"event_type":"codex-review-thread","client_payload":{"action":"unresolved","pr":42}}
```

Both `resolved` and `unresolved` request a fresh read. The payload cannot supply
a review decision. Without a receiver, use the manual refresh or wait for the
next review event or scheduled sweep. The schedule requests a sweep every five
minutes starting at minute 2. GitHub can delay or drop scheduled runs.
