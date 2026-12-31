import hashlib
import os
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

import linux_release as release


class LinuxReleaseTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.out = self.root / "assets"
        self.write("Cargo.toml", '[workspace.package]\nversion="1.2.3"')
        self.write("src-tauri/Cargo.toml", '[package]\nversion="1.2.3"')
        for path in ["frontend/package.json", "src-tauri/tauri.conf.json"]:
            self.write(path, '{"version":"1.2.3"}')
        for path in ["frontend/dist/index.html", "frontend/dist/assets/app.js",
                     "LICENSE", "docs/deployment.md"]:
            self.write(path)
        for binary in release.PROGRAMS:
            self.write(f"src-tauri/binaries/{binary}-{release.TARGET}").chmod(0o755)
        self.notes = self.write("docs/release/releasenote-v1.2.3.md", "# Release")
        self.write("src-tauri/target/release/coranto-desktop").chmod(0o755)
        self.bundle = "src-tauri/target/release/bundle/"
        self.deb = self.write(self.bundle + "deb/Coranto_1.2.3_amd64.deb")
        self.write(self.bundle + "rpm/Coranto-1.2.3-1.x86_64.rpm")
        self.write(self.bundle + "appimage/Coranto_1.2.3_amd64.AppImage")

    def write(self, name, content="fixture"):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        return path

    def stage(self):
        release.stage(self.root, self.out, release.version(self.root, "v1.2.3"))

    def test_assets_and_server_contents(self):
        self.stage()
        sums = (self.out / "SHA256SUMS").read_text().splitlines()
        self.assertEqual(len(sums), 6)
        with tarfile.open(self.out / "coranto-v1.2.3-linux-x86_64.tar.gz") as archive:
            self.assertIn("usr/bin/coranto-desktop", archive.getnames())
            self.assertIn("usr/lib/Coranto/dist/index.html", archive.getnames())
        self.assertEqual((self.out / self.notes.name).read_bytes(), self.notes.read_bytes())
        for line in sums:
            digest, name = line.split()
            self.assertEqual(hashlib.sha256((self.out / name).read_bytes()).hexdigest(), digest)
        prefix = "coranto-server-v1.2.3-linux-x86_64"
        with tarfile.open(self.out / f"{prefix}.tar.gz") as archive:
            for name in release.PROGRAMS:
                self.assertTrue(archive.getmember(f"{prefix}/{name}").mode & 0o111)
            self.assertIn(f"{prefix}/dist/assets/app.js", archive.getnames())
        with self.assertRaisesRegex(ValueError, "mix artifacts"):
            self.stage()

    def test_signing_requires_a_matching_key_and_unchanged_assets(self):
        self.stage()
        key = subprocess.check_output(["openssl", "genpkey", "-algorithm", "Ed25519"])
        public = self.root / "public"
        der = subprocess.check_output(
            ["openssl", "pkey", "-pubout", "-outform", "DER"], input=key
        )
        script = Path(__file__).with_name("sign_updates.sh").resolve()

        def sign():
            return subprocess.run(
                [script, self.out, public],
                env={**os.environ, "CORANTO_UPDATE_SIGNING_KEY": key.decode()},
                capture_output=True, timeout=10,
            ).returncode

        public.write_text("00" * 32)
        self.assertNotEqual(sign(), 0)
        public.write_text(der[-32:].hex())
        self.assertEqual(sign(), 0)
        self.assertEqual((self.out / "SHA256SUMS.sig").stat().st_size, 64)
        (self.out / self.notes.name).write_text("changed")
        self.assertNotEqual(sign(), 0)

    def test_only_matching_notes_and_translations_are_staged(self):
        translation = self.write("docs/release/releasenote-v1.2.3-zh.md", "说明")
        self.write("docs/release/releasenote-v1.2.30.md")
        self.write("docs/release/releasenote-v1.2.3-rc.1.md")
        self.stage()
        self.assertEqual(sorted(p.name for p in self.out.glob("*.md")),
                         sorted([self.notes.name, translation.name]))
        self.assertIn(translation.name, (self.out / "SHA256SUMS").read_text())

    def test_missing_release_notes(self):
        self.notes.unlink()
        with self.assertRaisesRegex(ValueError, "releasenote"):
            self.stage()

    def test_tag_and_manifest_mismatch(self):
        with self.assertRaisesRegex(ValueError, "Expected tag"):
            release.version(self.root, "v1.2.4")
        self.write("frontend/package.json", '{"version":"1.2.4"}')
        with self.assertRaisesRegex(ValueError, "disagree"):
            release.version(self.root)

    def test_missing_stale_or_ambiguous_package(self):
        self.deb.unlink()
        with self.assertRaisesRegex(ValueError, "deb package"):
            self.stage()
        self.write(self.bundle + "deb/Coranto_1.2.30_amd64.deb")
        with self.assertRaisesRegex(ValueError, "deb package"):
            self.stage()
        self.deb.write_text("fixture")
        with self.assertRaisesRegex(ValueError, "deb package"):
            self.stage()

    def test_dist_links_are_rejected(self):
        (self.root / "frontend/dist/link").symlink_to(self.root / "LICENSE")
        with self.assertRaisesRegex(ValueError, "Unexpected link"):
            self.stage()
