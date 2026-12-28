"""Remove merged PR heads without deleting subsequent work."""

import json
import os
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path


def api(path, *, paginate=False):
    args = ["gh", "api", "repos/" + os.environ["GITHUB_REPOSITORY"] + "/" + path]
    if paginate:
        args.extend(["--paginate", "--slurp"])
    data = json.loads(subprocess.check_output(args, timeout=60))
    return [item for page in data for item in page] if paginate else data


def recent_merges(now):
    # Don't sweep branches from before this workflow was installed.
    workflow = api("actions/workflows/cleanup-merged-branches.yml")
    cutoff = max(now - timedelta(days=1), datetime.fromisoformat(workflow["created_at"]))
    page = 1
    while True:
        pulls = api(f"pulls?state=closed&base=main&sort=updated&direction=desc&per_page=100&page={page}")
        for pr in pulls:
            if datetime.fromisoformat(pr["updated_at"]) < cutoff:
                return
            if pr["merged_at"] and datetime.fromisoformat(pr["merged_at"]) >= cutoff:
                yield pr
        if len(pulls) < 100:
            return
        page += 1


def cleanup(repo, pulls):
    candidates = {}
    for pr in pulls:
        head = pr["head"]
        if (pr["merged_at"] and pr["base"]["ref"] == "main"
                and (head["repo"] or {}).get("id") == repo["id"]
                and head["ref"] not in ("main", repo["default_branch"])):
            candidates[head["ref"]] = head["sha"]
    if not candidates:
        return

    branches = api("branches?per_page=100", paginate=True)
    for branch in branches:
        name = branch["name"]
        sha = candidates.get(name)
        if not sha or branch["protected"] is not False or branch["commit"]["sha"] != sha:
            continue
        # A stacked PR can use this branch as its base or its head.
        if any(pr["base"]["ref"] == name or pr["head"]["ref"] == name
               for pr in api("pulls?state=open&per_page=100", paginate=True)):
            continue

        # Git checks the expected SHA atomically, even if a push races the API reads.
        ref = "refs/heads/" + name
        subprocess.run(["git", "push", f"--force-with-lease={ref}:{sha}", "origin", ":" + ref],
                       check=True, timeout=60)
        print("Deleted merged branch", name)


if __name__ == "__main__":
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    if os.environ["GITHUB_EVENT_NAME"] == "schedule":
        cleanup(event["repository"], recent_merges(datetime.now(timezone.utc)))
    else:
        cleanup(event["repository"], [event["pull_request"]])
