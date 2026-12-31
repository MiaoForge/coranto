import unittest
from unittest.mock import patch

import release_candidate as release


class ReleaseCandidateTest(unittest.TestCase):
    def test_only_merged_release_pr(self):
        pr = dict(merged_at="now", base={"ref": "main"}, head={"ref": "release/v1.2.3"},
                  title="chore: prepare v1.2.3 release")
        self.assertTrue(release.candidate(pr, "v1.2.3"))
        for change in [dict(merged_at=None), dict(base={"ref": "other"}),
                       dict(title="ci: package"), dict(head={"ref": "feature"})]:
            self.assertFalse(release.candidate(pr | change, "v1.2.3"))

    def test_existing_tag_skips_release(self):
        with patch.object(release, "version", return_value="v0.1.0"), \
                patch.object(release, "output", return_value="v0.1.0") as output:
            release.select()
            output.assert_called_once_with("git", "tag", "--list", "v0.1.0")

    def test_both_checks_must_pass(self):
        ci = dict(name="Build, Test & Lint", conclusion="success", app={"slug": "github-actions"})
        packages = ci | dict(name="packages / Linux x86_64 installers and server")
        self.assertTrue(release.checks_passed([ci, packages]))
        self.assertFalse(release.checks_passed([ci]))
        for status in ["failure", "skipped", None]:
            self.assertFalse(release.checks_passed([ci | dict(conclusion=status), ci, packages]))

    def test_auto_merge_selects_merged_revision_using_pr_head_checks(self):
        import json
        from contextlib import redirect_stdout
        from io import StringIO

        pr = dict(merged_at="now", merge_commit_sha="merged", base={"ref": "main"},
                  head={"ref": "release/v1.2.3", "sha": "reviewed"},
                  title="chore: prepare v1.2.3 release")
        runs = [dict(name=name, conclusion="success", app={"slug": "github-actions"})
                for name in ("Build, Test & Lint", "packages / Linux x86_64 installers and server")]
        result = StringIO()
        with patch.object(release, "version", return_value="v1.2.3"), \
                patch.object(release, "output", side_effect=[
                    "", json.dumps([pr]), "docs/release/releasenote-v1.2.3.md",
                    json.dumps({"check_runs": runs}),
                ]) as output, patch.object(release.subprocess, "run") as git, redirect_stdout(result):
            release.select()
        git.assert_called_once_with(["git", "merge-base", "--is-ancestor", "merged", "HEAD"], check=True)
        self.assertIn("/commits/reviewed/check-runs", output.call_args.args[-1])
        self.assertEqual(result.getvalue(), "sha=merged\ntag=v1.2.3\n")
