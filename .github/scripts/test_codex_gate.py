import json
import unittest

from unittest.mock import patch

import codex_gate as gate
from codex_gate import eligible, evaluate


class ReviewGateTest(unittest.TestCase):
    def setUp(self):
        self.review = dict(commit_sha="head", status="completed",
                           has_any_findings=False, has_unresolved_findings=False)
        self.security = dict.fromkeys(self.review)

    def summary(self):
        state = json.dumps(dict(code_review=self.review, security_review=self.security))
        bot = {"databaseId": 199175422}
        return dict(author=bot, editor=bot, lastEditedAt="2026-12-27T00:00:00Z",
                    body="<!-- codex-pull-request-review-summary -->\n"
                         f"<!-- codex-review-state:v1 {state} -->\n<details>")

    def test_current_clean_review(self):
        self.assertEqual(evaluate([self.summary()], "head")[0], "success")

    def test_missing_duplicate_stale_or_untrusted(self):
        comment = self.summary()
        for comments in ([], [comment, comment], [dict(comment, author=None)],
                         [dict(comment, editor={"databaseId": 1})],
                         [dict(comment, body=comment["body"].replace("v1", "v2"))]):
            self.assertNotEqual(evaluate(comments, "head")[0], "success")
        self.assertEqual(evaluate([comment], "new")[0], "pending")

    def test_incomplete_or_unclean(self):
        for key, value in (("status", "running"), ("has_any_findings", True),
                           ("has_unresolved_findings", True), ("has_any_findings", None)):
            with self.subTest(key=key, value=value):
                original = self.review[key]
                self.review[key] = value
                self.assertNotEqual(evaluate([self.summary()], "head")[0], "success")
                self.review[key] = original

    def test_active_security_review_must_also_pass(self):
        self.security = dict(self.review, status="running")
        self.assertNotEqual(evaluate([self.summary()], "head")[0], "success")
        self.security = self.review.copy()
        self.assertEqual(evaluate([self.summary()], "head")[0], "success")


class ResolveTest(unittest.TestCase):
    def setUp(self):
        self.root = dict(author={"databaseId": 199175422}, lastEditedAt=None,
                         originalCommit={"oid": "old"}, body="<!-- codex-code-review-finding:v1 -->")
        self.thread = dict(isResolved=False, viewerCanResolve=True,
                           comments=dict(nodes=[self.root], totalCount=1))

    def test_only_prior_codex_findings(self):
        self.assertTrue(eligible(self.thread, "head"))
        for change in (dict(originalCommit=None), dict(originalCommit={"oid": "head"}),
                       dict(author=None), dict(author={"databaseId": 2}), dict(body="Other"),
                       dict(lastEditedAt="today", editor={})):
            thread = dict(self.thread, comments=dict(nodes=[dict(self.root, **change)], totalCount=1))
            self.assertFalse(eligible(thread, "head"))

    def test_preserve_participated_incomplete_or_unresolvable_threads(self):
        for change in (dict(isResolved=True), dict(viewerCanResolve=False),
                       dict(comments=dict(nodes=[self.root], totalCount=2)),
                       dict(comments=dict(nodes=[self.root, dict(author={})], totalCount=2))):
            self.assertFalse(eligible(dict(self.thread, **change), "head"))

    @patch("codex_gate.api")
    @patch("codex_gate.review_status", return_value=("failure", "findings"))
    def test_unclean_review_never_touches_threads(self, status, api):
        self.assertEqual(gate.reconcile("org/repo", 1, "head")[0], "failure")
        api.assert_not_called()

    @patch("codex_gate.pages")
    @patch("codex_gate.api")
    @patch("codex_gate.review_status", return_value=("success", "clean"))
    def test_recheck_head_before_resolving(self, status, api, pages):
        pages.return_value = [dict(reviewThreads=dict(nodes=[dict(self.thread, id="thread")]))]
        pr = dict(headRefOid="new", state="OPEN", baseRefName="main")
        api.return_value = dict(data=dict(node=dict(self.thread, pullRequest=pr)))
        self.assertEqual(gate.reconcile("org/repo", 1, "head")[0], "pending")
        api.assert_called_once_with("graphql", "-f", "query=" + gate.THREAD, "-f", "id=thread")

        pr["headRefOid"] = "head"
        api.side_effect = [api.return_value, dict(data=dict(resolveReviewThread=dict(
            thread=dict(isResolved=True))))]
        self.assertEqual(gate.reconcile("org/repo", 1, "head")[0], "success")
        api.assert_called_with("graphql", "-f", "query=" + gate.RESOLVE, "-f", "id=thread")
