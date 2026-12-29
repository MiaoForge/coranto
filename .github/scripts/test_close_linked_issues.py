import unittest
from datetime import datetime, timezone
from unittest import mock

import close_linked_issues as cli

REPO = "MiaoForge/coranto"


def make_issue(number, *, state="OPEN", repo=REPO, timeline=None):
    return {
        "number": number,
        "state": state,
        "repository": {"nameWithOwner": repo},
        "timelineItems": {"nodes": timeline or []},
    }


def make_pr(number, issues, *, base="main", merged_at="2026-12-29T08:40:00Z"):
    return (
        {
            "number": number,
            "baseRefName": base,
            "mergedAt": merged_at,
        },
        issues,
    )


class CloseLinkedIssuesTest(unittest.TestCase):
    def test_closes_open_same_repo_issue_merged_into_main(self):
        pr_map = {182: make_pr(182, [make_issue(131)])}
        with (
            mock.patch.object(cli, "fetch_closing_issues", side_effect=lambda _, n: pr_map[n]),
            mock.patch.object(cli, "api") as mock_api,
            mock.patch.object(cli, "report"),
        ):
            cli.close_linked_issues(REPO, [182])
        mock_api.assert_called_once_with(
            "issues/131",
            method="PATCH",
            fields={"state": "closed", "state_reason": "completed"},
        )

    def test_dry_run_does_not_patch_issue(self):
        pr_map = {182: make_pr(182, [make_issue(131)])}
        messages = []
        with (
            mock.patch.object(cli, "fetch_closing_issues", side_effect=lambda _, n: pr_map[n]),
            mock.patch.object(cli, "api") as mock_api,
            mock.patch.object(cli, "report", side_effect=messages.append),
        ):
            cli.close_linked_issues(REPO, [182], dry_run=True)
        mock_api.assert_not_called()
        self.assertIn("Would close #131 (from PR #182)", messages)

    def test_skips_issue_reopened_after_merge(self):
        reopened = [{"__typename": "ReopenedEvent", "createdAt": "2026-12-29T08:45:00Z"}]
        pr_map = {182: make_pr(182, [make_issue(131, timeline=reopened)])}
        with (
            mock.patch.object(cli, "fetch_closing_issues", side_effect=lambda _, n: pr_map[n]),
            mock.patch.object(cli, "api") as mock_api,
            mock.patch.object(cli, "report"),
        ):
            cli.close_linked_issues(REPO, [182])
        mock_api.assert_not_called()

    def test_closes_issue_reopened_before_merge(self):
        reopened = [{"__typename": "ReopenedEvent", "createdAt": "2026-12-29T07:00:00Z"}]
        pr_map = {182: make_pr(182, [make_issue(131, timeline=reopened)])}
        with (
            mock.patch.object(cli, "fetch_closing_issues", side_effect=lambda _, n: pr_map[n]),
            mock.patch.object(cli, "api") as mock_api,
            mock.patch.object(cli, "report"),
        ):
            cli.close_linked_issues(REPO, [182])
        mock_api.assert_called_once()

    def test_skips_cross_repo_closed_and_non_main_merges(self):
        pr_map = {
            10: make_pr(10, [make_issue(1)], base="develop"),
            11: make_pr(11, [make_issue(2)], merged_at=None),
            12: make_pr(
                12,
                [
                    make_issue(3, repo="other/repo"),
                    make_issue(4, state="CLOSED"),
                ],
            ),
        }
        with (
            mock.patch.object(cli, "fetch_closing_issues", side_effect=lambda _, n: pr_map[n]),
            mock.patch.object(cli, "api") as mock_api,
            mock.patch.object(cli, "report"),
        ):
            cli.close_linked_issues(REPO, [10, 11, 12])
        mock_api.assert_not_called()

    def test_deduplicates_issue_referenced_by_multiple_prs(self):
        pr_map = {
            180: make_pr(180, [make_issue(75)]),
            181: make_pr(181, [make_issue(75)]),
        }
        with (
            mock.patch.object(cli, "fetch_closing_issues", side_effect=lambda _, n: pr_map[n]),
            mock.patch.object(cli, "api") as mock_api,
            mock.patch.object(cli, "report"),
        ):
            cli.close_linked_issues(REPO, [180, 181])
        mock_api.assert_called_once()

    def test_recent_merges_stops_at_cutoff(self):
        now = datetime(2026, 12, 29, 9, 0, tzinfo=timezone.utc)
        page1 = [
            {
                "number": 182,
                "updated_at": "2026-12-29T08:42:53Z",
                "merged_at": "2026-12-29T08:42:53Z",
            },
            {
                "number": 181,
                "updated_at": "2026-12-29T08:39:19Z",
                "merged_at": None,
            },
            {
                "number": 150,
                "updated_at": "2026-12-27T00:00:00Z",
                "merged_at": "2026-12-27T00:00:00Z",
            },
        ]
        with mock.patch.object(cli, "api", return_value=page1):
            self.assertEqual(list(cli.recent_merges(now)), [182])


if __name__ == "__main__":
    unittest.main()
