import unittest
from unittest.mock import patch

from codex_refresh import targets


class RefreshTest(unittest.TestCase):
    def setUp(self):
        mock = patch("codex_refresh.api")
        self.api = mock.start()
        self.addCleanup(mock.stop)
        one = {"number": 1, "head": {"sha": "first"}}
        two = {"number": 2, "head": {"sha": "second"}}
        self.api.return_value = [[two], [two, one]]

    def test_schedule_and_manual_refresh_page_all_open_prs(self):
        for event, data in (("schedule", {}), ("workflow_dispatch", {"inputs": {"all_open": "true"}})):
            with self.subTest(event=event):
                self.assertEqual(targets(event, data, "org/repo"), [1, 2])
                self.api.assert_called_with("--paginate", "--slurp",
                                            "repos/org/repo/pulls?state=open&per_page=100")
        self.api.return_value = [[]]
        self.assertEqual(targets("schedule", {}, "org/repo"), [])

    def test_bulk_dispatch_cannot_carry_approval_or_single_pr_inputs(self):
        for inputs in ({}, {"all_open": "false"}, {"all_open": "true", "pr": "5"},
                       {"all_open": "true", "confirmed_head": "sha"},
                       {"all_open": "true", "confirmed_comments": "12"}):
            with self.assertRaises(ValueError):
                targets("workflow_dispatch", {"inputs": inputs}, "org/repo")
        self.api.assert_not_called()

    def test_stack_retarget_and_close_refresh_the_other_entries(self):
        event = "pull_request_target"
        edit = dict(action="edited", number=1, changes={"title": {}})
        self.assertEqual(targets(event, edit, "org/repo"), [])
        self.assertEqual(targets(event, dict(action="reopened", number=1), "org/repo"), [1])
        self.api.assert_not_called()
        edit["changes"]["base"] = {"ref": {"from": "main"}}
        self.assertEqual(targets(event, edit, "org/repo"), [1, 2])
        self.assertEqual(targets(event, dict(action="closed"), "org/repo"), [1, 2])

    def test_review_run_associations_and_fork_fallback(self):
        run = dict(pull_requests=[{"number": 4}, {"number": 4}], head_sha="second")
        data = {"workflow_run": run}
        self.assertEqual(targets("workflow_run", data, "org/repo"), [4])
        self.api.assert_not_called()
        run["pull_requests"] = []
        self.assertEqual(targets("workflow_run", data, "org/repo"), [2])
        run["head_sha"] = "stale"
        self.assertEqual(targets("workflow_run", data, "org/repo"), [])

    def test_thread_notifications_can_only_select_a_positive_pr_number(self):
        for action in ("resolved", "unresolved"):
            data = {"client_payload": {"action": action, "pr": 7}}
            self.assertEqual(targets("repository_dispatch", data, "org/repo"), [7])
        for number in (None, -1, 0, True, "7", [7]):
            data = {"client_payload": {"action": "resolved", "pr": number}}
            with self.assertRaises(ValueError):
                targets("repository_dispatch", data, "org/repo")
        with self.assertRaises(ValueError):
            targets("repository_dispatch", {"client_payload": {"action": "approve", "pr": 7}}, "org/repo")
        self.api.assert_not_called()
