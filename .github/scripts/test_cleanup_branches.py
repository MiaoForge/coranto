import subprocess
import tempfile
import unittest
from contextlib import chdir
from datetime import datetime, timezone
from unittest.mock import patch

import cleanup_branches as cleanup


REPO = dict(id=1, default_branch="stable")


def pull(name="feat/topic", repo=REPO, merged="2026-01-02T08:00:00Z"):
    return dict(head=dict(ref=name, sha="abc", repo=repo), base=dict(ref="main"),
                updated_at="2026-01-02T09:00:00Z", merged_at=merged)


def branch(name="feat/topic", protected=False, sha="abc"):
    return dict(name=name, protected=protected, commit=dict(sha=sha))


class CleanupTest(unittest.TestCase):
    @patch("cleanup_branches.subprocess.run")
    @patch("cleanup_branches.api")
    def test_only_unchanged_unprotected_merged_heads(self, api, run):
        pulls = [pull(), pull("main"), pull("stable"), pull("protected"), pull("moved"),
                 pull("deleted"), pull("fork", dict(id=2)), pull("closed", merged=None),
                 pull("removed", None), dict(pull("other"), base=dict(ref="release"))]
        api.side_effect = [[branch("protected", True), branch("moved", sha="def")] +
                           [branch(name) for name in ("main", "stable", "fork", "closed",
                                                      "removed", "other", "feat/topic")], []]
        cleanup.cleanup(REPO, pulls)
        run.assert_called_once_with(
            ["git", "push", "--force-with-lease=refs/heads/feat/topic:abc",
             "origin", ":refs/heads/feat/topic"], check=True, timeout=60)

    @patch("cleanup_branches.subprocess.run")
    @patch("cleanup_branches.api")
    def test_open_dependencies_in_either_direction(self, api, run):
        for dependent in (pull(), dict(pull("next"), base=dict(ref="feat/topic"))):
            api.side_effect = [[branch()], [dependent]]
            cleanup.cleanup(REPO, [pull()])
        run.assert_not_called()

    @patch("cleanup_branches.api")
    def test_schedule_limits_by_installation_and_merge_time(self, api):
        now = datetime(2026, 1, 2, 10, tzinfo=timezone.utc)
        for installed in ("2026-01-02T07:00:00Z", "2025-12-01T00:00:00Z"):
            api.side_effect = [dict(created_at=installed), [
                pull("old", merged="2026-01-01T09:00:00Z"),
                pull("closed", merged=None), pull()]]
            self.assertEqual(list(cleanup.recent_merges(now)), [pull()])
        api.side_effect = [dict(created_at="2026-01-02T09:00:00Z"), [pull()]]
        self.assertEqual(list(cleanup.recent_merges(now)), [])

    @patch("cleanup_branches.api")
    def test_git_rejects_concurrent_update(self, api):
        # Exercise the deletion refspec against a disposable local remote.
        with tempfile.TemporaryDirectory() as directory, chdir(directory):
            def git(*args, stdin=None):
                return subprocess.check_output(["git", *args], input=stdin, text=True).strip()

            git("init", "-q", "--bare", "-b", "main")
            git("remote", "add", "origin", directory)
            tree = git("mktree", stdin="")

            def commit(message):
                return git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.org",
                           "commit-tree", tree, "-m", message)

            old, new = commit("old"), commit("new")
            ref = "refs/heads/feat/topic"
            git("update-ref", ref, new)
            pr = pull()
            pr["head"]["sha"] = old
            api.side_effect = [[branch(sha=old)], [], [branch(sha=old)], []]
            with self.assertRaises(subprocess.CalledProcessError):
                cleanup.cleanup(REPO, [pr])
            self.assertEqual(git("rev-parse", ref), new)
            git("update-ref", ref, old)
            cleanup.cleanup(REPO, [pr])
            self.assertEqual(git("branch", "--list"), "")
