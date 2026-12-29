import json
import subprocess
import unittest

from unittest.mock import patch

import codex_gate as gate
from codex_gate import eligible, evaluate, evaluate_findings, finding_severity, summary_state


def finding_thread(level="P2", color="yellow", resolved=False, outdated=False,
                   orig="head", commit="head", author_id=199175422,
                   editor_id=None, edited_at=None, body=None):
    if body is None:
        badge = f"**<sub><sub>![{level} Badge](https://img.shields.io/badge/{level}-{color}?style=flat)</sub></sub>  Sample**\n\n"
        body = badge + "<!-- codex-code-review-finding:v1 -->"
    return dict(
        isResolved=resolved,
        isOutdated=outdated,
        comments=dict(nodes=[dict(
            author={"databaseId": author_id} if author_id is not None else None,
            editor={"databaseId": editor_id} if editor_id is not None else None,
            lastEditedAt=edited_at,
            originalCommit={"oid": orig} if orig is not None else None,
            commit={"oid": commit} if commit is not None else None,
            body=body,
        )]),
    )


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

    def test_active_review_waits_without_reporting_failure(self):
        for state in ("queued", "running", "in_progress", "pending"):
            self.review.update(status=state, has_any_findings=None, has_unresolved_findings=None)
            self.assertEqual(summary_state([self.summary()], "head")[0], "pending")
        self.review["status"] = "failed"
        self.assertEqual(summary_state([self.summary()], "head")[0], "failure")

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
        self.thread = dict(isResolved=False,
                           comments=dict(nodes=[self.root], totalCount=1))

    @patch("codex_gate.subprocess.check_output", return_value=b"{}")
    def test_optional_resolver_token_is_scoped_to_mutation(self, run):
        with patch.dict(gate.os.environ, GH_TOKEN="actions", CODEX_RESOLVE_TOKEN="bot"):
            gate.api("graphql", "query=" + gate.THREAD)
            gate.api("graphql", "query=" + gate.RESOLVE, resolve=True)
            gate.api("repos/org/repo/statuses/head")
            gate.os.environ["CODEX_RESOLVE_TOKEN"] = ""
            gate.api("graphql", "query=" + gate.RESOLVE, resolve=True)
        envs = [call.kwargs["env"] for call in run.call_args_list]
        self.assertEqual([env["GH_TOKEN"] for env in envs], ["actions", "bot", "actions", "actions"])
        self.assertTrue(all("CODEX_RESOLVE_TOKEN" not in env for env in envs))

    def test_only_prior_codex_findings(self):
        self.assertTrue(eligible(self.thread, "head"))
        for change in (dict(originalCommit=None), dict(originalCommit={"oid": "head"}),
                       dict(author=None), dict(author={"databaseId": 2}), dict(body="Other"),
                       dict(lastEditedAt="today", editor={})):
            thread = dict(self.thread, comments=dict(nodes=[dict(self.root, **change)], totalCount=1))
            self.assertFalse(eligible(thread, "head"))

    def test_preserve_participated_incomplete_or_resolved_threads(self):
        for change in (dict(isResolved=True),
                       dict(comments=dict(nodes=[self.root], totalCount=2)),
                       dict(comments=dict(nodes=[self.root, dict(author={})], totalCount=2))):
            self.assertFalse(eligible(dict(self.thread, **change), "head"))

    @patch("codex_gate.api")
    @patch("codex_gate.review_status", return_value=("failure", "findings", None))
    def test_unclean_review_never_touches_threads(self, status, api):
        self.assertEqual(gate.reconcile("org/repo", 1, "head")[0], "failure")
        api.assert_not_called()

    @patch("codex_gate.pages")
    @patch("codex_gate.api")
    @patch("codex_gate.review_status", return_value=("success", "clean", "clean"))
    def test_mutation_decides_permission_for_prior_codex_threads(self, status, api, pages):
        pr = dict(headRefOid="head", state="OPEN", baseRefName="main")
        thread = dict(self.thread, id="thread", viewerCanResolve=False, pullRequest=pr)
        pages.return_value = [dict(reviewThreads=dict(nodes=[thread]))]
        read = dict(data=dict(node=thread))
        resolved = dict(data=dict(resolveReviewThread=dict(thread=dict(isResolved=True))))
        api.side_effect = [read, resolved]
        self.assertEqual(gate.reconcile("org/repo", 1, "head")[0], "success")
        api.assert_called_with("graphql", "-f", "query=" + gate.RESOLVE, "-f", "id=thread", resolve=True)

        api.side_effect = [read, subprocess.CalledProcessError(1, "gh")]
        with patch("builtins.print") as log:
            self.assertEqual(gate.reconcile("org/repo", 1, "head")[0], "failure")
            log.assert_called_once_with("::error::GitHub could not resolve Codex thread", "thread")

        thread["comments"] = dict(nodes=[self.root, dict(author=None)], totalCount=2)
        api.reset_mock()
        api.side_effect = [read]
        self.assertEqual(gate.reconcile("org/repo", 1, "head")[0], "success")
        api.assert_called_once_with("graphql", "-f", "query=" + gate.THREAD, "-f", "id=thread")

    @patch("codex_gate.pages")
    @patch("codex_gate.api")
    @patch("codex_gate.review_status", return_value=("success", "clean", "clean"))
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
        api.assert_called_with("graphql", "-f", "query=" + gate.RESOLVE, "-f", "id=thread", resolve=True)


class SeverityFilterTest(unittest.TestCase):
    def setUp(self):
        self.review = dict(commit_sha="head", status="completed",
                           has_any_findings=True, has_unresolved_findings=True)
        self.security = dict.fromkeys(self.review)

    def summary(self):
        state = json.dumps(dict(code_review=self.review, security_review=self.security))
        bot = {"databaseId": 199175422}
        return dict(author=bot, editor=bot, lastEditedAt="2026-12-27T00:00:00Z",
                    body="<!-- codex-pull-request-review-summary -->\n"
                         f"<!-- codex-review-state:v1 {state} -->\n<details>")

    def reconcile_threads(self, threads):
        pr = dict(headRefOid="head", state="OPEN", baseRefName="main")
        resolved = []
        for key, thread in threads.items():
            thread.update(id=key, pullRequest=pr)
            thread["comments"]["totalCount"] = len(thread["comments"]["nodes"])

        def pages(query, repo, number):
            if query == gate.QUERY:
                return [dict(pr, comments=dict(nodes=[self.summary()]))]
            return [dict(pr, reviewThreads=dict(nodes=list(threads.values())))]

        def api(command, flag, query, field, identifier, resolve=False):
            key = identifier.removeprefix("id=")
            if not resolve:
                return dict(data=dict(node=threads[key]))
            self.assertEqual(query, "query=" + gate.RESOLVE)
            resolved.append(key)
            threads[key]["isResolved"] = True
            return dict(data=dict(resolveReviewThread=dict(thread=dict(isResolved=True))))

        with patch("codex_gate.pages", pages), patch("codex_gate.api", api):
            status, _ = gate.reconcile("org/repo", 36, "head")
        return status, resolved

    def test_confirmed_prior_fix_is_independent_of_new_blocker(self):
        old = finding_thread("P1", "orange", orig="old")
        old["comments"]["nodes"].append(dict(author=dict(databaseId=gate.BOT_ID),
                                             lastEditedAt=None, body="Verified fixed at head"))
        current = finding_thread("P0", "red")
        unverified = finding_thread("P1", "orange", orig="older")
        threads = dict(old=old, current=current, unverified=unverified)
        self.assertEqual(self.reconcile_threads(threads), ("failure", ["old"]))
        self.assertEqual(gate.evaluate_findings(list(threads.values()), "head", True),
                         ("failure", "Blocking Codex P0-P1 findings: 1 current, 1 prior"))

    def test_fix_confirmation_must_be_latest_trusted_and_for_this_head(self):
        for reply in (dict(author=None), dict(body="Verified fixed at old"),
                      dict(lastEditedAt="today", editor=None), dict(body="Still broken")):
            old = finding_thread("P1", "orange", orig="old")
            confirmation = dict(author=dict(databaseId=gate.BOT_ID), lastEditedAt=None,
                                body="Verified fixed at head")
            old["comments"]["nodes"].extend([confirmation, dict(confirmation, **reply)])
            self.assertEqual(self.reconcile_threads(dict(old=old)), ("failure", []))

    @patch.dict(gate.os.environ, GITHUB_EVENT_NAME="workflow_dispatch",
                CONFIRMED_HEAD="head", CONFIRMED_COMMENTS="5000000123, 456", GITHUB_RUN_ATTEMPT="1")
    def test_dispatch_targets_only_confirmed_prior_bot_comments(self):
        old = finding_thread("P1", "orange", orig="old")
        old["comments"]["nodes"][0]["fullDatabaseId"] = "5000000123"
        current = finding_thread("P1", "orange")
        current["comments"]["nodes"][0]["fullDatabaseId"] = 456
        for change in (dict(CONFIRMED_HEAD="older"), dict(GITHUB_RUN_ATTEMPT="2"),
                       dict(GITHUB_EVENT_NAME="issue_comment"), dict(CONFIRMED_COMMENTS="50000001234")):
            with patch.dict(gate.os.environ, change):
                self.assertEqual(self.reconcile_threads(dict(old=old)), ("failure", []))
        self.assertEqual(self.reconcile_threads(dict(old=old, current=current)), ("failure", ["old"]))

    def test_resolved_prior_blockers_on_head_override_stale_summary(self):
        threads = {level: finding_thread(level, color, orig="old", resolved=True)
                   for level, color in (("P0", "red"), ("P1", "orange"))}
        self.assertEqual(self.reconcile_threads(threads), ("success", []))
        threads["P1"]["isResolved"] = False
        self.assertEqual(self.reconcile_threads(threads), ("failure", []))

    def test_clean_review_still_counts_current_and_participated_blockers(self):
        self.review.update(has_any_findings=False, has_unresolved_findings=False)
        old = finding_thread("P1", "orange", orig="old")
        self.assertEqual(self.reconcile_threads(dict(old=old)), ("success", ["old"]))
        old["isResolved"] = False
        old["comments"]["nodes"].append(dict(author=None))
        self.assertEqual(self.reconcile_threads(dict(old=old)), ("failure", []))
        current = finding_thread("P1", "orange")
        self.assertEqual(self.reconcile_threads(dict(current=current)), ("failure", []))

    @patch.dict(gate.os.environ, GITHUB_REPOSITORY="org/repo")
    @patch("codex_gate.api")
    @patch("codex_gate.pages")
    @patch("codex_gate.protected_heads", return_value={56: "main"})
    def test_refresh_publishes_only_changes_without_resolving_reopened_threads(self, heads, pages, api):
        pr = dict(headRefOid="head", state="OPEN", baseRefName="main")
        thread = finding_thread("P1", "orange", orig="old", resolved=True)
        self.review.update(has_any_findings=False, has_unresolved_findings=False)
        snapshot = dict(pr, comments=dict(nodes=[self.summary()]), reviewThreads=dict(nodes=[thread]))
        pages.return_value = [snapshot]
        current = dict(state="open", base=dict(ref="main"), head=dict(sha="head"))
        previous = dict(context="Codex Review Gate", state="failure", description="old")
        api.side_effect = [current, dict(statuses=[previous]), {}]
        gate.main(56, refresh=True)
        self.assertIn("state=success", api.call_args.args)
        previous.update(state="success", target_url="https://github.com/org/repo/pull/56?base=main",
                        description=api.call_args.args[-1].split("=", 1)[1])
        api.reset_mock()
        api.side_effect = [current, dict(statuses=[previous])]
        gate.main(56, refresh=True)
        self.assertEqual(api.call_count, 2)
        thread["isResolved"] = False
        api.side_effect = [current, dict(statuses=[previous]), {}]
        gate.main(56, refresh=True)
        self.assertIn("state=failure", api.call_args.args)

    @patch.dict(gate.os.environ, GITHUB_REPOSITORY="org/repo")
    @patch("codex_gate.api")
    @patch("codex_gate.pages")
    @patch("codex_gate.protected_heads", return_value={42: "pr/previous"})
    def test_stack_review_uses_required_context_and_rechecks_base(self, heads, pages, api):
        base = "pr/previous"
        current = dict(state="open", base=dict(ref=base), head=dict(sha="head"))
        self.review.update(has_any_findings=False, has_unresolved_findings=False)
        snapshot = dict(headRefOid="head", state="OPEN", baseRefName=base,
                        comments=dict(nodes=[self.summary()]), reviewThreads=dict(nodes=[]))
        pages.return_value = [snapshot]
        api.side_effect = [current, dict(statuses=[]), {}]
        gate.main(42)
        self.assertIn("context=Codex Review Gate", api.call_args.args)
        self.assertIn("state=success", api.call_args.args)
        snapshot["baseRefName"] = "main"
        api.side_effect = [current, dict(statuses=[]), {}]
        gate.main(42, refresh=True)
        self.assertIn("state=pending", api.call_args.args)
        self.assertIn("context=Codex Review Gate", api.call_args.args)

    @patch("codex_gate.api")
    def test_native_stack_trunk_and_same_sha_across_pages(self, api):
        def page(*nodes):
            return dict(data=dict(repository=dict(pullRequests=dict(nodes=nodes))))

        pr = dict(number=42, headRefOid="head", baseRefName="feature", stack=None)
        api.return_value = [
            page(pr, dict(pr, number=43, stack=dict(baseRefName="release"))),
            page(dict(pr, number=44, stack=dict(baseRefName="main")),
                 dict(pr, number=45, baseRefName="main"),
                 dict(pr, number=46, baseRefName="main", headRefOid="other")),
        ]
        self.assertEqual(gate.protected_heads("org/repo", "head"), {44: "feature", 45: "main"})

    @patch.dict(gate.os.environ, GITHUB_REPOSITORY="org/repo", GITHUB_SERVER_URL="https://github.com")
    @patch("codex_gate.protected_heads")
    @patch("codex_gate.api")
    @patch("codex_gate.pages")
    def test_repeat_review_preserves_only_the_same_pass_and_checks_live_blockers(self, pages, api, heads):
        heads.return_value = {42: "main"}
        current = dict(state="open", base=dict(ref="main"), head=dict(sha="head"))
        previous = dict(context=gate.GATE, state="success", description="passed",
                        target_url="https://github.com/org/repo/pull/42?base=main")
        self.review.update(status="running", has_any_findings=None, has_unresolved_findings=None)
        threads = []
        snapshot = dict(headRefOid="head", state="OPEN", baseRefName="main",
                        reviewThreads=dict(nodes=threads))
        pages.return_value = [snapshot]

        def run(prior, refresh=False):
            snapshot["comments"] = dict(nodes=[self.summary()])
            api.reset_mock()
            api.side_effect = [current, dict(statuses=[prior] if prior else []), {}]
            gate.main(42, refresh=refresh)
            self.assertIn("repos/org/repo/commits/head/status?per_page=100", api.call_args_list[1].args)
            self.assertLessEqual(api.call_count, 3)
            return api.call_args.args if api.call_count > 2 else ()

        for refresh in (True, False):
            self.assertEqual(run(previous, refresh), ())
            self.assertIn("state=pending", run(None, refresh))
            self.assertIn("state=pending", run(dict(previous, target_url="another PR"), refresh))
            self.assertIn("state=pending", run(dict(previous, state="failure"), refresh))
            threads.append(finding_thread("P1", "orange"))
            self.assertIn("state=failure", run(previous, refresh))
            threads.clear()
        self.review.update(has_unresolved_findings=True)
        self.assertIn("state=pending", run(previous))
        self.review.update(commit_sha="old", has_unresolved_findings=None)
        self.assertIn("state=pending", run(previous))
        self.review.update(commit_sha="head", status="failed")
        self.assertIn("state=failure", run(previous))
        self.review.update(status="running")
        self.security = self.review.copy()
        self.assertIn("state=failure", run(previous))
        self.security = dict.fromkeys(self.review)
        self.review.update(status="completed", has_any_findings=False, has_unresolved_findings=False)
        previous["description"] = gate.evaluate_findings([], "head", False)[1]
        self.assertEqual(run(previous), ())
        heads.return_value = {42: "main", 43: "other"}
        self.assertIn("state=pending", run(previous))
        heads.return_value = {43: "main"}
        current["base"]["ref"] = snapshot["baseRefName"] = "feature"
        self.assertIn("context=Codex Review Gate (PR #42)", run(previous))

    def test_two_current_p2_threads_and_unchanged_summary(self):
        threads = dict(first=finding_thread(), second=finding_thread())
        self.assertEqual(self.reconcile_threads(threads), ("success", ["first", "second"]))
        self.assertEqual(self.reconcile_threads(threads), ("success", []))

    def test_mixed_review_keeps_blockers_and_human_replies(self):
        discussion = finding_thread()
        discussion["comments"]["nodes"].append(dict(author=None))
        threads = dict(critical=finding_thread("P0", "red"),
                       prior=finding_thread("P1", "orange", orig="old"),
                       discussion=discussion, minor=finding_thread("P3", "blue"))
        self.assertEqual(self.reconcile_threads(threads), ("failure", ["minor"]))

    def test_resolved_old_p2_cannot_explain_missing_current_findings(self):
        old = finding_thread(resolved=True, orig="old")
        self.assertEqual(self.reconcile_threads(dict(old=old)), ("failure", []))

    def test_parse_severity_badge(self):
        self.assertEqual(finding_severity(finding_thread("P0", "red")["comments"]["nodes"][0]["body"]), 0)
        self.assertEqual(finding_severity(finding_thread("P1", "orange")["comments"]["nodes"][0]["body"]), 1)
        self.assertEqual(finding_severity(finding_thread("P2", "yellow")["comments"]["nodes"][0]["body"]), 2)
        self.assertEqual(finding_severity(finding_thread("P3", "blue")["comments"]["nodes"][0]["body"]), 3)
        self.assertIsNone(finding_severity(
            "**<sub><sub>![P2 Badge](https://img.shields.io/badge/P1-orange?style=flat)</sub></sub>  Mismatch**\n"
            "<!-- codex-code-review-finding:v1 -->"
        ))
        self.assertIsNone(finding_severity("No badge\n<!-- codex-code-review-finding:v1 -->"))
        self.assertIsNone(finding_severity(
            "Intro line\n**<sub><sub>![P2 Badge](https://img.shields.io/badge/P2-yellow?style=flat)</sub></sub>  Quoted**\n"
            "<!-- codex-code-review-finding:v1 -->"
        ))

    def test_summary_state_routes_code_review_findings(self):
        self.assertEqual(summary_state([self.summary()], "head")[2], "check_unresolved")
        self.review["has_unresolved_findings"] = False
        self.assertEqual(summary_state([self.summary()], "head")[2], "check_resolved")
        self.review["has_any_findings"] = False
        self.assertEqual(summary_state([self.summary()], "head")[2], "clean")

    def test_summary_state_keeps_security_review_strict(self):
        self.security = dict(commit_sha="head", status="completed",
                             has_any_findings=True, has_unresolved_findings=True)
        status, _, mode = summary_state([self.summary()], "head")
        self.assertEqual((status, mode), ("failure", "stop"))

    def test_blocks_p0_and_p1_but_ignores_p2_and_lower(self):
        self.assertEqual(evaluate_findings([finding_thread("P2", "yellow")], "head", True)[0], "success")
        self.assertEqual(evaluate_findings([finding_thread("P3", "blue")], "head", True)[0], "success")
        self.assertEqual(evaluate_findings([finding_thread("P0", "red")], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings([finding_thread("P1", "orange")], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings(
            [finding_thread("P1", "orange"), finding_thread("P2", "yellow")], "head", True
        )[0], "failure")

    def test_old_non_outdated_p1_blocks_while_old_outdated_p1_is_ignored(self):
        non_outdated = finding_thread("P1", "orange", orig="old", commit="head", outdated=False)
        outdated = finding_thread("P1", "orange", orig="old", commit="old", outdated=True)
        current_p2 = finding_thread("P2", "yellow")
        self.assertEqual(evaluate_findings([non_outdated, current_p2], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings([outdated, current_p2], "head", True)[0], "success")

    def test_tampered_unknown_or_missing_findings_fail_closed(self):
        tampered = finding_thread("P2", "yellow", edited_at="today", editor_id=1)
        marker_stripped = finding_thread(edited_at="today", editor_id=1, body="Edited without marker")
        ordinary_p2 = finding_thread("P2", "yellow")
        unknown = finding_thread(body="No badge\n<!-- codex-code-review-finding:v1 -->")
        human = finding_thread("P2", "yellow", author_id=2)
        self.assertEqual(evaluate_findings([tampered], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings([marker_stripped, ordinary_p2], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings([unknown], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings([human], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings([], "head", True)[0], "failure")
        self.assertEqual(evaluate_findings([], "head", False)[0], "success")
