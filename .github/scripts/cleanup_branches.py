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


def report(message):
    print(message, flush=True)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as summary:
            # Indent as literal text so branch names cannot introduce Markdown.
            print("    " + message, file=summary)


def cleanup(repo, pulls, *, dry_run=False):
    report("Merged branch cleanup (preview)" if dry_run else "Merged branch cleanup")
    candidates = {}
    for pr in pulls:
        head = pr["head"]
        name = head["ref"]
        if not pr["merged_at"] or pr["base"]["ref"] != "main":
            report(f"Skip {name} (not merged into main)")
        elif (head["repo"] or {}).get("id") != repo["id"]:
            report(f"Skip {name} (different or missing repository)")
        elif name in ("main", repo["default_branch"]):
            report(f"Skip {name} (default branch)")
        elif name not in candidates or pr["merged_at"] > candidates[name]["merged_at"]:
            candidates[name] = pr
    if not candidates:
        report("No eligible merges")
        return

    branches = {b["name"]: b for b in api("branches?per_page=100", paginate=True)}
    for name, pr in candidates.items():
        branch = branches.get(name)
        sha = pr["head"]["sha"]
        if not branch:
            report(f"Skip {name} (already deleted)")
        elif branch["protected"] is not False:
            report(f"Skip {name} (protected)")
        elif not sha or branch["commit"]["sha"] != sha:
            report(f"Skip {name} (head changed)")
        elif any(p["base"]["ref"] == name or p["head"]["ref"] == name
                 for p in api("pulls?state=open&per_page=100", paginate=True)):
            report(f"Skip {name} (open PR)")
        elif dry_run:
            report(f"Would delete {name} at {sha}")
        else:
            # The lease protects new pushes racing the API reads.
            ref = "refs/heads/" + name
            try:
                subprocess.run(["git", "push", f"--force-with-lease={ref}:{sha}", "origin", ":" + ref],
                               check=True, timeout=60)
            except subprocess.SubprocessError:
                report(f"Failed to delete {name} at {sha}")
                raise
            report(f"Deleted {name} at {sha}")


def main(trigger, event):
    # Completion events are only a wake-up. Never trust a PR's artifacts or
    # branch name for deletion. Read merged PRs from the repository instead.
    if trigger == "pull_request":
        pulls = [event["pull_request"]]
    elif trigger in ("workflow_run", "schedule", "workflow_dispatch"):
        pulls = recent_merges(datetime.now(timezone.utc))
    else:
        raise ValueError(f"Unsupported cleanup trigger {trigger}")
    dry_run = trigger == "workflow_dispatch" and event.get("inputs", {}).get("dry_run") != "false"
    cleanup(event["repository"], pulls, dry_run=dry_run)


if __name__ == "__main__":
    main(os.environ["GITHUB_EVENT_NAME"], json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()))
