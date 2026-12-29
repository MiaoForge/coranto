"""Translate the Codex bot's current review summary into a required commit status."""

import json
import os
import re
import subprocess
import sys
from urllib.parse import quote

GATE = "Codex Review Gate"
RUNNING = ("pending", "Waiting for Codex to complete review")
BOT_ID = 199175422
HEADER = "<!-- codex-pull-request-review-summary -->"
PREFIX = "<!-- codex-review-state:v1 "
FINDING_MARKER = "<!-- codex-code-review-finding:v1 -->"
MAX_BLOCKING_SEVERITY = 1  # Block P0 and P1; ignore P2 and lower.
BADGE = re.compile(
    r"^\*\*<sub><sub>!\[(?P<alt>P[0-9]+) Badge\]"
    r"\(https://img\.shields\.io/badge/(?P<label>P[0-9]+)-[A-Za-z0-9_-]+"
    r"(?:\?style=flat)?\)</sub></sub>\s"
)
QUERY = """
query($owner: String!, $repo: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      headRefOid state baseRefName
      comments(first: 100, after: $endCursor) {
        nodes {
          author { ... on Bot { databaseId } }
          editor { ... on Bot { databaseId } }
          lastEditedAt
          body
        }
        pageInfo { hasNextPage endCursor }
      }
    }
  }
}
"""


def clean(review, sha):
    return (
        isinstance(review, dict)
        and review.get("commit_sha") == sha
        and review.get("status") == "completed"
        and review.get("has_any_findings") is False
        and review.get("has_unresolved_findings") is False
    )


def finding_severity(body):
    if not isinstance(body, str) or FINDING_MARKER not in body:
        return None
    first = body.splitlines()[0] if body else ""
    match = BADGE.match(first)
    if not match or match.group("alt") != match.group("label"):
        return None
    return int(match.group("alt")[1:])


def summary_state(comments, sha):
    summaries = [c for c in comments if (c["author"] or {}).get("databaseId") == BOT_ID
                 and c["body"].startswith(HEADER)]
    if len(summaries) != 1:
        return "pending", "Waiting for a unique Codex review summary", "stop"
    summary = summaries[0]
    if summary["lastEditedAt"] and (summary["editor"] or {}).get("databaseId") != BOT_ID:
        return "failure", "Codex summary edited by another account", "stop"

    # The summary is an undocumented format. Unknown versions must never pass.
    try:
        line = summary["body"].splitlines()[1]
        if not line.startswith(PREFIX) or not line.endswith(" -->"):
            raise ValueError
        state = json.loads(line[len(PREFIX):-4])
        review = state["code_review"]
        security = state["security_review"]
    except (ValueError, KeyError, TypeError, IndexError):
        return "failure", "Unrecognized Codex review summary", "stop"

    if isinstance(review, dict) and review.get("commit_sha") != sha:
        return "pending", "Waiting for Codex to review this commit", "stop"
    inactive = dict(commit_sha=None, status=None, has_any_findings=None, has_unresolved_findings=None)
    if security != inactive and not clean(security, sha):
        return "failure", "Security review incomplete or findings reported", "stop"
    if isinstance(review, dict) and review.get("status") in ("queued", "running", "in_progress", "pending"):
        if review.get("has_unresolved_findings") or review.get("has_any_findings"):
            return "pending", "Waiting for updated Codex findings", "stop"
        return (*RUNNING, "running")
    review_done = (
        isinstance(review, dict)
        and review.get("commit_sha") == sha
        and review.get("status") == "completed"
        and isinstance(review.get("has_any_findings"), bool)
        and isinstance(review.get("has_unresolved_findings"), bool)
    )
    if not review_done:
        return "failure", "Code review incomplete or findings reported", "stop"
    if not review["has_any_findings"] and not review["has_unresolved_findings"]:
        return "success", "Codex completed review without findings", "clean"
    mode = "check_unresolved" if review["has_unresolved_findings"] else "check_resolved"
    return "failure", "Code review incomplete or findings reported", mode


def evaluate(comments, sha):
    return summary_state(comments, sha)[:2]


def evaluate_findings(threads, sha, unresolved_reported):
    current_blockers = 0
    prior_blockers = 0
    ignored = 0
    resolved_on_head = False
    for thread in threads:
        nodes = thread["comments"]["nodes"]
        if not nodes:
            continue
        root = nodes[0]
        if (root["author"] or {}).get("databaseId") != BOT_ID:
            continue
        original = (root.get("originalCommit") or {}).get("oid")
        commit = (root.get("commit") or {}).get("oid")
        if thread.get("isResolved"):
            # GitHub maps earlier findings to the current head when their lines
            # survive. Resolving those threads need not update the bot summary.
            trusted = not root.get("lastEditedAt") or (root.get("editor") or {}).get("databaseId") == BOT_ID
            if trusted and (original == sha or (commit == sha and not thread.get("isOutdated"))):
                severity = finding_severity(root.get("body"))
                if severity is not None and (original == sha or severity <= MAX_BLOCKING_SEVERITY):
                    resolved_on_head = True
            continue
        if thread.get("isOutdated") and original != sha and commit != sha:
            continue
        # Validate edits before trusting mutable body content such as FINDING_MARKER.
        if root.get("lastEditedAt") and (root.get("editor") or {}).get("databaseId") != BOT_ID:
            return "failure", "Codex finding edited by another account"
        if FINDING_MARKER not in (root.get("body") or ""):
            continue
        severity = finding_severity(root.get("body"))
        if severity is None:
            return "failure", "Unrecognized Codex finding severity"
        if severity <= MAX_BLOCKING_SEVERITY:
            if original and original != sha:
                prior_blockers += 1
            else:
                current_blockers += 1
        else:
            ignored += 1
    if current_blockers or prior_blockers:
        return "failure", (f"Blocking Codex P0-P1 findings: {current_blockers} current, "
                           f"{prior_blockers} prior")
    if ignored:
        return "success", f"Codex code review passed ({ignored} below-P1 finding(s) ignored)"
    if unresolved_reported and not resolved_on_head:
        return "failure", "Code review reported findings without matching Codex threads"
    return "success", "Codex code review passed without unresolved P0-P1 findings"


def api(*args, resolve=False):
    env = os.environ.copy()
    resolver = env.pop("CODEX_RESOLVE_TOKEN", None)
    if resolve and resolver:
        env["GH_TOKEN"] = resolver
    return json.loads(subprocess.check_output(["gh", "api", *args], env=env))


FINDINGS = """
query($owner: String!, $repo: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      headRefOid state baseRefName
      reviewThreads(first: 100, after: $endCursor) {
        nodes {
          isResolved isOutdated
          comments(first: 1) {
            nodes {
              author { ... on Bot { databaseId } }
              editor { ... on Bot { databaseId } }
              lastEditedAt body
              originalCommit { oid }
              commit { oid }
            }
          }
        }
        pageInfo { hasNextPage endCursor }
      }
    }
  }
}
"""


THREADS = """
query($owner: String!, $repo: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $endCursor) {
        nodes { id isResolved }
        pageInfo { hasNextPage endCursor }
      }
    }
  }
}
"""

THREAD = """
query($id: ID!) {
  node(id: $id) {
    ... on PullRequestReviewThread {
      isResolved
      pullRequest { headRefOid state baseRefName }
      comments(first: 100) {
        totalCount
        nodes {
          author { ... on Bot { databaseId } }
          editor { ... on Bot { databaseId } }
          fullDatabaseId lastEditedAt body originalCommit { oid }
        }
      }
    }
  }
}
"""

RESOLVE = """
mutation($id: ID!) {
  resolveReviewThread(input: {threadId: $id}) { thread { isResolved } }
}
"""


def manually_confirmed(root, sha):
    # Dispatch is restricted to main. Never replay approvals on job reruns.
    if (os.getenv("GITHUB_EVENT_NAME") != "workflow_dispatch"
            or os.getenv("GITHUB_RUN_ATTEMPT") != "1"
            or os.getenv("CONFIRMED_HEAD") != sha):
        return False
    ids = os.getenv("CONFIRMED_COMMENTS", "").replace(",", " ").split()
    return bool(root.get("fullDatabaseId")) and str(root["fullDatabaseId"]) in ids


def eligible(thread, sha, *, clean_review=True):
    if thread["isResolved"]:
        return False
    comments = thread["comments"]["nodes"]
    # Skip partial histories, including a human reply beyond the first page.
    if not comments or len(comments) != thread["comments"]["totalCount"]:
        return False
    for comment in comments:
        if (comment["author"] or {}).get("databaseId") != BOT_ID:
            return False
        if comment["lastEditedAt"] and (comment["editor"] or {}).get("databaseId") != BOT_ID:
            return False
    root = comments[0]
    original = (root["originalCommit"] or {}).get("oid")
    severity = finding_severity(root["body"])
    if severity is not None and severity > MAX_BLOCKING_SEVERITY:
        return True
    if not original or original == sha or FINDING_MARKER not in root["body"]:
        return False
    if clean_review and len(comments) == 1:
        return True
    # A mixed review says nothing about which prior findings were fixed.
    # Only the last trusted reply can confirm this specific revision.
    if severity is None:
        return False
    return manually_confirmed(root, sha) or (
        len(comments) > 1 and comments[-1]["body"].strip() == f"Verified fixed at {sha}"
    )


def current(pr, sha, base):
    return pr["state"] == "OPEN" and pr["baseRefName"] == base and pr["headRefOid"] == sha


def pages(query, repo, number):
    owner, name = repo.split("/")
    result = api("graphql", "--paginate", "--slurp", "-f", f"query={query}",
                 "-f", f"owner={owner}", "-f", f"repo={name}", "-F", f"number={number}")
    return [page["data"]["repository"]["pullRequest"] for page in result]


def review_status(repo, number, sha, base="main"):
    snapshots = pages(QUERY, repo, number)
    if not all(current(pr, sha, base) for pr in snapshots):
        return "pending", "Pull request changed during review", None
    status, description, mode = summary_state(
        [c for pr in snapshots for c in pr["comments"]["nodes"]], sha
    )
    if mode == "stop":
        return status, description, None
    finding_snapshots = pages(FINDINGS, repo, number)
    if not all(current(pr, sha, base) for pr in finding_snapshots):
        return "pending", "Pull request changed during review", None
    threads = [t for pr in finding_snapshots for t in pr["reviewThreads"]["nodes"]]
    result = evaluate_findings(
        threads, sha, unresolved_reported=(mode == "check_unresolved")
    )
    if mode == "running":
        # A second pass must still notice newly opened blockers, but cannot
        # authorize thread resolution or grant a new approval.
        return (*result, None) if result[0] == "failure" else (*RUNNING, None)
    return (*result, "clean" if mode == "clean" else "minor")


def reconcile(repo, number, sha, base="main"):
    status, description, policy = review_status(repo, number, sha, base)
    if policy is None:
        return status, description
    for page in pages(THREADS, repo, number):
        for item in page["reviewThreads"]["nodes"]:
            if item["isResolved"]:
                continue
            # Re-read replies and the head immediately before each mutation.
            args = ("-f", "id=" + item["id"])
            thread = api("graphql", "-f", "query=" + THREAD, *args)["data"]["node"]
            if not current(thread["pullRequest"], sha, base):
                return "pending", "Pull request changed during review"
            if not eligible(thread, sha, clean_review=policy == "clean"):
                nodes = thread["comments"]["nodes"]
                if nodes and (nodes[0]["author"] or {}).get("databaseId") == BOT_ID:
                    print("Retained Codex comment", nodes[0].get("fullDatabaseId"), "on", sha)
                continue
            # The viewer hint can be false for Actions. Let GitHub authorize
            # the mutation after checking the full thread and current head.
            try:
                result = api("graphql", "-f", "query=" + RESOLVE, *args, resolve=True)
            except subprocess.CalledProcessError:
                print("::error::GitHub could not resolve Codex thread", item["id"])
                return "failure", "Could not resolve Codex review thread (see gate logs)"
            if not result["data"]["resolveReviewThread"]["thread"]["isResolved"]:
                return "failure", "Could not resolve Codex review thread"
            print("Resolved Codex finding", item["id"])
            status, description, policy = review_status(repo, number, sha, base)
            if policy is None:
                return status, description
    return status, description


OPEN_PRS = """
query($owner: String!, $repo: String!, $endCursor: String) {
  repository(owner: $owner, name: $repo) {
    pullRequests(states: OPEN, first: 100, after: $endCursor) {
      nodes { number headRefOid baseRefName stack { baseRefName } }
      pageInfo { hasNextPage endCursor }
    }
  }
}
"""


def protected_heads(repo, sha):
    # A commit status belongs to a SHA, not a PR. Check every open PR
    # targeting main (including native stacks) before sharing its context.
    owner, name = repo.split("/")
    result = api("graphql", "--paginate", "--slurp", "-f", f"query={OPEN_PRS}",
                 "-f", f"owner={owner}", "-f", f"repo={name}")
    return {pr["number"]: pr["baseRefName"]
            for page in result for pr in page["data"]["repository"]["pullRequests"]["nodes"]
            if pr["headRefOid"] == sha
            and (pr["baseRefName"] == "main" or (pr["stack"] or {}).get("baseRefName") == "main")}


def main(number, *, refresh=False):
    repo = os.environ["GITHUB_REPOSITORY"]
    pr = api(f"repos/{repo}/pulls/{number}")
    if pr["state"] != "open":
        return
    sha = pr["head"]["sha"]
    base = pr["base"]["ref"]
    if refresh:
        # Refresh must not automatically resolve reopened threads.
        status, description, _ = review_status(repo, number, sha, base)
    else:
        status, description = reconcile(repo, number, sha, base)

    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    target = f"{server}/{repo}/pull/{number}?base={quote(base, safe='')}"
    heads = protected_heads(repo, sha)
    context = f"{GATE} (PR #{number})"
    if number in heads:
        context = GATE
        if len(heads) > 1:
            target = f"{server}/{repo}/commit/{sha}"
            status, description = "pending", "Multiple PRs targeting main share this commit"
        elif heads[number] != base:
            status, description = "pending", "Pull request changed during review"

    combined = api(f"repos/{repo}/commits/{sha}/status?per_page=100")
    previous = next((s for s in combined["statuses"] if s["context"] == context), None)
    if previous and previous.get("target_url") == target:
        if (previous["state"], previous["description"]) == (status, description):
            return
        if previous["state"] == "success" and (status, description) == RUNNING:
            print(sha, "Keeping completed review during a repeat run")
            return

    print(sha, status, description)
    api(f"repos/{repo}/statuses/{sha}", "-f", f"context={context}",
        "-f", f"state={status}", "-f", f"target_url={target}", "-f", f"description={description}")


if __name__ == "__main__":
    main(int(sys.argv[1]), refresh=sys.argv[2:] == ["--refresh"])
