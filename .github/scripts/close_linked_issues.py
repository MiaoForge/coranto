"""Close open issues linked to PRs merged into main."""

import json
import os
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path

CLOSING_ISSUES_QUERY = """
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number
      baseRefName
      mergedAt
      closingIssuesReferences(first: 100, after: $cursor) {
        pageInfo {
          hasNextPage
          endCursor
        }
        nodes {
          number
          state
          repository { nameWithOwner }
          timelineItems(last: 1, itemTypes: [CLOSED_EVENT, REOPENED_EVENT]) {
            nodes {
              __typename
              ... on ClosedEvent { createdAt }
              ... on ReopenedEvent { createdAt }
            }
          }
        }
      }
    }
  }
}
"""


def parse_timestamp(value):
    return datetime.fromisoformat(value.replace("Z", "+00:00"))


def api(path, *, method="GET", fields=None):
    args = ["gh", "api", "repos/" + os.environ["GITHUB_REPOSITORY"] + "/" + path]
    if method != "GET":
        args.extend(["-X", method])
    for key, value in (fields or {}).items():
        args.extend(["-f", f"{key}={value}"])
    return json.loads(subprocess.check_output(args, timeout=60))


def graphql(query, **variables):
    args = ["gh", "api", "graphql", "-f", f"query={query}"]
    for key, value in variables.items():
        if value is None:
            continue
        if isinstance(value, int):
            args.extend(["-F", f"{key}={value}"])
        else:
            args.extend(["-f", f"{key}={value}"])
    payload = json.loads(subprocess.check_output(args, timeout=60))
    if errors := payload.get("errors"):
        raise RuntimeError(f"GraphQL query failed: {errors}")
    return payload["data"]


def recent_merges(now):
    cutoff = now - timedelta(days=1)
    page = 1
    while True:
        pulls = api(
            f"pulls?state=closed&base=main&sort=updated&direction=desc&per_page=100&page={page}"
        )
        for pr in pulls:
            if parse_timestamp(pr["updated_at"]) < cutoff:
                return
            if pr["merged_at"] and parse_timestamp(pr["merged_at"]) >= cutoff:
                yield pr["number"]
        if len(pulls) < 100:
            return
        page += 1


def fetch_closing_issues(repo_full_name, pr_number):
    owner, name = repo_full_name.split("/", 1)
    cursor = None
    issues = []
    pr_meta = None
    while True:
        data = graphql(
            CLOSING_ISSUES_QUERY,
            owner=owner,
            name=name,
            number=pr_number,
            cursor=cursor,
        )
        pr = data["repository"]["pullRequest"]
        if not pr:
            return None, []
        pr_meta = {
            "number": pr["number"],
            "baseRefName": pr["baseRefName"],
            "mergedAt": pr["mergedAt"],
        }
        conn = pr["closingIssuesReferences"]
        issues.extend(conn["nodes"])
        if not conn["pageInfo"]["hasNextPage"]:
            return pr_meta, issues
        cursor = conn["pageInfo"]["endCursor"]


def report(message):
    print(message, flush=True)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as summary:
            print("    " + message, file=summary)


def close_linked_issues(repo_full_name, pr_numbers, *, dry_run=False):
    report("Close linked issues (preview)" if dry_run else "Close linked issues")
    closed = set()
    for pr_number in sorted(set(pr_numbers)):
        pr, issues = fetch_closing_issues(repo_full_name, pr_number)
        if not pr or not pr["mergedAt"] or pr["baseRefName"] != "main":
            report(f"Skip PR #{pr_number} (not merged into main)")
            continue
        merged_at = parse_timestamp(pr["mergedAt"])
        for issue in issues:
            num = issue["number"]
            if issue["repository"]["nameWithOwner"] != repo_full_name:
                report(f"Skip #{num} from PR #{pr_number} (different repository)")
            elif issue["state"] != "OPEN":
                report(f"Skip #{num} from PR #{pr_number} (already {issue['state'].lower()})")
            elif num in closed:
                continue
            else:
                events = (issue.get("timelineItems") or {}).get("nodes") or []
                if events and parse_timestamp(events[-1]["createdAt"]) >= merged_at:
                    report(
                        f"Skip #{num} from PR #{pr_number} "
                        f"({events[-1]['__typename']} after merge)"
                    )
                elif dry_run:
                    report(f"Would close #{num} (from PR #{pr_number})")
                    closed.add(num)
                else:
                    api(
                        f"issues/{num}",
                        method="PATCH",
                        fields={"state": "closed", "state_reason": "completed"},
                    )
                    report(f"Closed #{num} (from PR #{pr_number})")
                    closed.add(num)
    if not closed:
        report("No eligible issues to close")


def main(trigger, event):
    repo_full_name = event["repository"]["full_name"]
    if trigger == "pull_request":
        pr_numbers = [event["pull_request"]["number"]]
    elif trigger in ("workflow_run", "schedule", "workflow_dispatch"):
        pr_numbers = list(recent_merges(datetime.now(timezone.utc)))
    else:
        raise ValueError(f"Unsupported trigger {trigger}")
    dry_run = trigger == "workflow_dispatch" and event.get("inputs", {}).get("dry_run") != "false"
    close_linked_issues(repo_full_name, pr_numbers, dry_run=dry_run)


if __name__ == "__main__":
    main(os.environ["GITHUB_EVENT_NAME"], json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()))
