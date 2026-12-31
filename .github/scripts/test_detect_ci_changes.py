import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import detect_ci_changes as detect


def expected(**enabled):
    flags = detect.all_modules(False)
    for key, value in enabled.items():
        if key not in flags:
            raise AssertionError(f"Unknown module flag: {key}")
        flags[key] = value
    return flags


class ClassifyChangesTest(unittest.TestCase):
    def test_empty_list_enables_no_modules(self):
        self.assertEqual(detect.classify_changes([]), expected())

    def test_docs_only_skips_all_modules(self):
        self.assertEqual(
            detect.classify_changes(["README.md", "README-zh.md", "docs/release/v0.1.0.md"]),
            expected(),
        )

    def test_shared_infra_runs_all_modules(self):
        for path in (
            ".github/workflows/ci.yml",
            ".github/scripts/detect_ci_changes.py",
            "./.github/workflows/ci.yml",
        ):
            with self.subTest(path=path):
                self.assertEqual(detect.classify_changes([path]), detect.all_modules(True))

    def test_scripts_only_runs_scripts(self):
        self.assertEqual(
            detect.classify_changes([
                ".github/scripts/codex_gate.py",
                ".github/scripts/test_detect_ci_changes.py",
            ]),
            expected(run_scripts=True),
        )

    def test_hygiene_paths_only_run_hygiene(self):
        for path in (
            "AGENTS.md",
            "docs/README.md",
            "design/prototype/index.html",
            "design/prototype/README.md",
        ):
            with self.subTest(path=path):
                self.assertEqual(detect.classify_changes([path]), expected(run_hygiene=True))

    def test_packages_on_release_changes(self):
        for path in ["docs/release/releasenote-v1.2.3.md",
                     ".github/workflows/linux-packages.yml", ".github/workflows/release.yml",
                     ".github/scripts/publish_release.py",
                     ".github/scripts/linux_release.py", ".github/scripts/check_linux_packages.sh",
                     "src-tauri/scripts/prepare-sidecars.sh", "src-tauri/tauri.linux.conf.json"]:
            self.assertTrue(detect.classify_changes([path])["run_packages"], path)

    def test_non_core_crate_runs_only_rust(self):
        self.assertEqual(
            detect.classify_changes(["crates/coranto-guardrail/src/lib.rs"]),
            expected(run_rust=True),
        )

    def test_coranto_core_runs_rust_and_frontend_for_ts_rs(self):
        self.assertEqual(
            detect.classify_changes(["crates/coranto-core/src/api.rs"]),
            expected(run_rust=True, run_frontend=True),
        )

    def test_root_cargo_files_run_rust_and_frontend_not_tauri(self):
        for path in ("Cargo.toml", "Cargo.lock"):
            with self.subTest(path=path):
                self.assertEqual(
                    detect.classify_changes([path]),
                    expected(run_rust=True, run_frontend=True),
                )

    def test_frontend_only_runs_frontend(self):
        self.assertEqual(
            detect.classify_changes(["frontend/src/App.tsx", "frontend/pnpm-lock.yaml"]),
            expected(run_frontend=True),
        )

    def test_tauri_only_runs_tauri(self):
        self.assertEqual(
            detect.classify_changes(["src-tauri/src/main.rs", "src-tauri/Cargo.toml"]),
            expected(run_tauri=True),
        )

    def test_combined_changes_union_modules(self):
        self.assertEqual(
            detect.classify_changes([
                "crates/coranto-mail/src/lib.rs",
                "frontend/src/main.tsx",
                "src-tauri/tauri.conf.json",
                "AGENTS.md",
            ]),
            expected(run_rust=True, run_frontend=True, run_tauri=True, run_hygiene=True, run_packages=True),
        )

    def test_windows_separators_and_leading_dots_are_normalized(self):
        self.assertEqual(
            detect.classify_changes([r".\src-tauri\src\lib.rs", r".\design\prototype\app.js"]),
            expected(run_tauri=True, run_hygiene=True),
        )


class DetectChangesEventTest(unittest.TestCase):
    def test_push_and_workflow_dispatch_run_all_modules(self):
        for event in ("push", "workflow_dispatch"):
            with self.subTest(event=event):
                flags, _ = detect.detect_changes(event, diff_fn=lambda *_: self.fail("should not diff"))
                self.assertEqual(flags, detect.all_modules(True))

    def test_unknown_event_falls_back_to_all_modules(self):
        flags, reason = detect.detect_changes("schedule")
        self.assertEqual(flags, detect.all_modules(True))
        self.assertIn("schedule", reason)

    def test_missing_or_zero_sha_falls_back_to_all_modules(self):
        for base, head in ((None, "abc"), ("abc", None), ("", "abc"), ("0" * 40, "abc"), ("abc", "0" * 40)):
            with self.subTest(base=base, head=head):
                flags, _ = detect.detect_changes(
                    "pull_request",
                    base,
                    head,
                    diff_fn=lambda *_: self.fail("should not diff"),
                )
                self.assertEqual(flags, detect.all_modules(True))

    def test_git_diff_failure_falls_back_to_all_modules(self):
        def failing_diff(_base, _head):
            raise subprocess.CalledProcessError(128, ["git", "diff"])

        flags, reason = detect.detect_changes(
            "pull_request",
            "1111111111111111111111111111111111111111",
            "2222222222222222222222222222222222222222",
            diff_fn=failing_diff,
        )
        self.assertEqual(flags, detect.all_modules(True))
        self.assertIn("falling back", reason)

    def test_empty_git_diff_falls_back_to_all_modules(self):
        flags, reason = detect.detect_changes(
            "pull_request",
            "1111111111111111111111111111111111111111",
            "2222222222222222222222222222222222222222",
            diff_fn=lambda *_: [],
        )
        self.assertEqual(flags, detect.all_modules(True))
        self.assertIn("empty diff", reason)

    def test_pull_request_uses_diff_results(self):
        seen = {}

        def fake_diff(base, head):
            seen["args"] = (base, head)
            return ["frontend/src/App.tsx"]

        flags, _ = detect.detect_changes("pull_request", "aaa", "bbb", diff_fn=fake_diff)
        self.assertEqual(seen["args"], ("aaa", "bbb"))
        self.assertEqual(flags, expected(run_frontend=True))

    def test_diff_changed_files_uses_no_renames_and_nul_delimiter(self):
        fake_proc = subprocess.CompletedProcess(
            args=["git", "diff"],
            returncode=0,
            stdout=b"crates/coranto-core/src/old.rs\0frontend/src/new file.ts\0",
        )
        with patch("detect_ci_changes.subprocess.run", return_value=fake_proc) as run:
            files = detect.diff_changed_files("base123", "head456")

        self.assertEqual(files, ["crates/coranto-core/src/old.rs", "frontend/src/new file.ts"])
        cmd = run.call_args.args[0]
        self.assertIn("--no-renames", cmd)
        self.assertIn("-z", cmd)
        self.assertEqual(cmd[-1], "base123...head456")

    def test_main_writes_github_output_file(self):
        with tempfile.TemporaryDirectory() as directory:
            out_file = Path(directory) / "github_output"
            with patch("detect_ci_changes.diff_changed_files", return_value=["src-tauri/src/lib.rs"]):
                code = detect.main([
                    "--event-name", "pull_request",
                    "--base-sha", "aaa",
                    "--head-sha", "bbb",
                    "--github-output", str(out_file),
                ])
            self.assertEqual(code, 0)
            self.assertEqual(
                out_file.read_text(encoding="utf-8"),
                "run_scripts=false\n"
                "run_hygiene=false\n"
                "run_rust=false\n"
                "run_frontend=false\n"
                "run_tauri=true\n"
                "run_packages=false\n",
            )


if __name__ == "__main__":
    unittest.main()
