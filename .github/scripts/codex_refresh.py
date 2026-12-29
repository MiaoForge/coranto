"""Choose PRs to refresh without granting the event sender approval authority."""

import json
import os

from codex_gate import api


def targets(event, payload, repo):
    head = None
    if event == "workflow_dispatch":
        inputs = payload["inputs"]
        if inputs.get("all_open") != "true" or any(
            inputs.get(key) for key in ("pr", "confirmed_head", "confirmed_comments")
        ):
            raise ValueError("Specify one PR or select all_open without confirmation inputs")
    elif event == "repository_dispatch":
        data = payload["client_payload"]
        if data.get("action") not in ("resolved", "unresolved"):
            raise ValueError("Expected a resolved or unresolved review thread")
        number = data.get("pr")
        if type(number) is not int or number <= 0:
            raise ValueError("Expected a positive PR number")
        return [number]
    elif event == "workflow_run":
        # Fork runs can lack PR associations. Match GitHub's head SHA against
        # open PRs without reading artifacts or running PR-controlled code.
        run = payload["workflow_run"]
        if run["pull_requests"]:
            return sorted({pr["number"] for pr in run["pull_requests"]})
        head = run["head_sha"]
        if not head:
            return []
    elif event == "pull_request_target":
        if payload["action"] == "reopened":
            return [payload["number"]]
        if payload["action"] == "edited" and "base" not in payload["changes"]:
            return []
        # Closing or retargeting a stack entry can change other PRs' trunks.
    elif event != "schedule":
        raise ValueError("Unexpected refresh event")

    pages = api("--paginate", "--slurp", f"repos/{repo}/pulls?state=open&per_page=100")
    return sorted({pr["number"] for page in pages for pr in page
                   if head is None or pr["head"]["sha"] == head})


if __name__ == "__main__":
    with open(os.environ["GITHUB_EVENT_PATH"]) as event_file:
        numbers = targets(os.environ["GITHUB_EVENT_NAME"], json.load(event_file),
                          os.environ["GITHUB_REPOSITORY"])
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print("numbers=" + json.dumps(numbers), file=output)
