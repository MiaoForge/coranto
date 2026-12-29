"""Select the exact merged release PR for the current version, never an existing tag."""

import json
import subprocess

from linux_release import ROOT, version


def candidate(pr, tag):
    return (
        pr["merged_at"] is not None
        and pr["base"]["ref"] == "main"
        and pr["head"]["ref"] == f"release/{tag}"
        and pr["title"] == f"chore: prepare {tag} release"
    )


def checks_passed(runs):
    # GitHub lists the newest run first. Never accept a previous successful attempt.
    required = {"Build, Test & Lint", "packages / Linux x86_64 installers and server"}
    for run in runs:
        if run["name"] in required and run["app"]["slug"] == "github-actions":
            if run["conclusion"] != "success":
                return False
            required.remove(run["name"])
    return not required


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def select():
    tag = version(ROOT)
    if output("git", "tag", "--list", tag):
        return
    pulls = json.loads(output("gh", "api", "repos/{owner}/{repo}/pulls?state=closed"
                             "&base=main&sort=updated&direction=desc&per_page=100"))
    for pr in pulls:
        if not candidate(pr, tag):
            continue
        sha = pr["merge_commit_sha"]
        subprocess.run(["git", "merge-base", "--is-ancestor", sha, "HEAD"], check=True)
        notes = f"docs/release/releasenote-{tag}.md"
        if notes not in output("git", "diff", "--name-only", f"{sha}^", sha).splitlines():
            raise ValueError("The release PR must include its release notes")
        head = pr["head"]["sha"]
        runs = json.loads(output("gh", "api", f"repos/{{owner}}/{{repo}}/commits/{head}/check-runs?per_page=100"))
        if not checks_passed(runs["check_runs"]):
            raise ValueError("Missing successful CI and packaging checks on the release PR")
        print(f"sha={sha}")
        print(f"tag={tag}")
        return


if __name__ == "__main__":
    select()
