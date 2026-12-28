"""Translate the Codex bot's current review summary into a required commit status."""

import json
import os
import subprocess
import sys

BOT_ID = 199175422
HEADER = "<!-- codex-pull-request-review-summary -->"
PREFIX = "<!-- codex-review-state:v1 "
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


def evaluate(comments, sha):
    summaries = [c for c in comments if (c["author"] or {}).get("databaseId") == BOT_ID
                 and c["body"].startswith(HEADER)]
    if len(summaries) != 1:
        return "pending", "Waiting for a unique Codex review summary"
    summary = summaries[0]
    if summary["lastEditedAt"] and (summary["editor"] or {}).get("databaseId") != BOT_ID:
        return "failure", "Codex summary edited by another account"

    # The summary is an undocumented format. Unknown versions must never pass.
    try:
        line = summary["body"].splitlines()[1]
        if not line.startswith(PREFIX) or not line.endswith(" -->"):
            raise ValueError
        state = json.loads(line[len(PREFIX):-4])
        review = state["code_review"]
        security = state["security_review"]
    except (ValueError, KeyError, TypeError, IndexError):
        return "failure", "Unrecognized Codex review summary"

    if isinstance(review, dict) and review.get("commit_sha") != sha:
        return "pending", "Waiting for Codex to review this commit"
    if not clean(review, sha):
        return "failure", "Code review incomplete or findings reported"
    inactive = dict(commit_sha=None, status=None, has_any_findings=None, has_unresolved_findings=None)
    if security != inactive and not clean(security, sha):
        return "failure", "Security review incomplete or findings reported"
    return "success", "Codex completed review without findings"


def api(*args):
    return json.loads(subprocess.check_output(["gh", "api", *args]))


THREADS = """
query($owner: String!, $repo: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $endCursor) {
        nodes { id isResolved viewerCanResolve }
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
      isResolved viewerCanResolve
      pullRequest { headRefOid state baseRefName }
      comments(first: 100) {
        totalCount
        nodes {
          author { ... on Bot { databaseId } }
          editor { ... on Bot { databaseId } }
          lastEditedAt body originalCommit { oid }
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


def eligible(thread, sha):
    if thread["isResolved"] or not thread["viewerCanResolve"]:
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
    return bool(original and original != sha and "<!-- codex-code-review-finding:v1 -->" in root["body"])


def current(pr, sha):
    return pr["state"] == "OPEN" and pr["baseRefName"] == "main" and pr["headRefOid"] == sha


def pages(query, repo, number):
    owner, name = repo.split("/")
    result = api("graphql", "--paginate", "--slurp", "-f", f"query={query}",
                 "-f", f"owner={owner}", "-f", f"repo={name}", "-F", f"number={number}")
    return [page["data"]["repository"]["pullRequest"] for page in result]


def review_status(repo, number, sha):
    snapshots = pages(QUERY, repo, number)
    if not all(current(pr, sha) for pr in snapshots):
        return "pending", "Pull request changed during review"
    return evaluate([c for pr in snapshots for c in pr["comments"]["nodes"]], sha)


def reconcile(repo, number, sha):
    status = review_status(repo, number, sha)
    if status[0] != "success":
        return status
    for page in pages(THREADS, repo, number):
        for item in page["reviewThreads"]["nodes"]:
            if item["isResolved"] or not item["viewerCanResolve"]:
                continue
            # Re-read replies and the head immediately before each mutation.
            args = ("-f", "id=" + item["id"])
            thread = api("graphql", "-f", "query=" + THREAD, *args)["data"]["node"]
            if not current(thread["pullRequest"], sha):
                return "pending", "Pull request changed during review"
            if not eligible(thread, sha):
                continue
            result = api("graphql", "-f", "query=" + RESOLVE, *args)
            if not result["data"]["resolveReviewThread"]["thread"]["isResolved"]:
                return "failure", "Could not resolve Codex review thread"
            print("Resolved prior Codex finding", item["id"])
            status = review_status(repo, number, sha)
            if status[0] != "success":
                return status
    return status


def main(number):
    repo = os.environ["GITHUB_REPOSITORY"]
    pr = api(f"repos/{repo}/pulls/{number}")
    if pr["state"] != "open" or pr["base"]["ref"] != "main":
        return
    sha = pr["head"]["sha"]

    def publish(status, description):
        print(sha, status, description)
        api(f"repos/{repo}/statuses/{sha}", "-f", "context=Codex Review Gate",
            "-f", f"state={status}", "-f", f"description={description}")

    publish("pending", "Checking Codex review summary")
    publish(*reconcile(repo, number, sha))


if __name__ == "__main__":
    main(int(sys.argv[1]))
