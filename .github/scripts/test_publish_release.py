import hashlib
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import call, patch

import publish_release as release


class PublishReleaseTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.assets = Path(tmp.name)
        self.notes = self.assets / "releasenote-v1.2.3.md"
        self.notes.write_text("Release notes")
        self.package = self.assets / "coranto.deb"
        self.package.write_bytes(b"package")
        self.api = self.enterContext(patch.object(release, "api"))
        self.tags = self.enterContext(patch.object(subprocess, "check_output", return_value=""))
        self.upload = self.enterContext(patch.object(subprocess, "run"))
        self.enterContext(patch.object(release.time, "sleep"))

    def publish(self):
        release.publish("v1.2.3", "merged", self.assets)

    def snapshot(self, *paths):
        return {"id": 42, "assets": [
            {"name": path.name, "digest": "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()}
            for path in paths
        ]}

    def test_direct_publication_retries_only_missing_assets_before_latest(self):
        self.api.side_effect = [self.snapshot(), self.snapshot(self.package),
                                self.snapshot(self.package, self.notes), {}]
        self.upload.side_effect = [subprocess.CalledProcessError(1, "gh"), None]
        self.publish()
        endpoint = release.RELEASES + "/42"
        self.assertEqual(self.api.call_args_list, [
            call(release.RELEASES, "POST", {
                "tag_name": "v1.2.3", "target_commitish": "merged", "name": "Coranto v1.2.3",
                "body": "Release notes", "draft": False, "prerelease": False, "make_latest": "false",
            }),
            call(endpoint), call(endpoint), call(endpoint, "PATCH", {"make_latest": "true"}),
        ])
        upload = ["gh", "release", "upload", "v1.2.3"]
        self.assertEqual(self.upload.call_args_list, [
            call(upload + [str(self.package), str(self.notes)], check=True),
            call(upload + [str(self.notes)], check=True),
        ])

    def test_existing_draft_stops_before_creation(self):
        self.tags.return_value = "v1.2.3\nv1.2.2\n"
        with self.assertRaisesRegex(ValueError, "already exists"):
            self.publish()
        self.api.assert_not_called()
        self.upload.assert_not_called()

    def test_digest_mismatch_never_promotes_or_replaces(self):
        wrong = self.snapshot(self.package)
        wrong["assets"][0]["digest"] = "sha256:wrong"
        self.api.side_effect = [self.snapshot(), wrong]
        with self.assertRaisesRegex(ValueError, "digest"):
            self.publish()
        self.upload.assert_called_once()
        self.assertEqual(self.api.call_count, 2)

    def test_incomplete_release_is_never_promoted(self):
        self.api.return_value = self.snapshot()
        with self.assertRaisesRegex(RuntimeError, "Incomplete"):
            self.publish()
        self.assertEqual(self.upload.call_count, 3)
        self.assertFalse(any("PATCH" in action.args for action in self.api.call_args_list))
