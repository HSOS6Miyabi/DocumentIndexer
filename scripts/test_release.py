"""Tests for native distribution contents and release publication decisions."""

import copy
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import package_release
import publish_release


COMMIT = "a" * 40
OTHER_COMMIT = "b" * 40


class FakeGitHub:
    repository = "example/DocumentIndexer"

    def __init__(self, release=None, tag=None):
        self.current = release
        self.tag = tag
        self.commands = []
        self.interrupt_upload = False
        self.corrupt_upload = False
        self.move_tag_after_upload = False

    def release(self, tag):
        return copy.deepcopy(self.current)

    def tag_commit(self, tag):
        return self.tag

    def run(self, *arguments):
        self.commands.append(arguments)
        operation = arguments[1]
        if operation == "create":
            self.current = {
                "draft": True,
                "tag_name": arguments[2],
                "target_commitish": arguments[arguments.index("--target") + 1],
                "assets": [],
                "html_url": "https://github.com/example/DocumentIndexer/releases/tag/v0.1.1",
            }
        elif operation == "upload":
            self.current["assets"] = []
            for filename in arguments[3:arguments.index("--repo")]:
                asset = Path(filename)
                self.current["assets"].append({
                    "name": asset.name,
                    "state": "uploaded",
                    "size": asset.stat().st_size + int(self.corrupt_upload),
                    "digest": f"sha256:{publish_release.sha256(asset)}",
                })
                if self.interrupt_upload:
                    raise RuntimeError("Upload interrupted")
            if self.move_tag_after_upload:
                self.tag = OTHER_COMMIT
        elif operation == "edit":
            self.current["draft"] = False
            self.tag = arguments[arguments.index("--target") + 1]
        else:
            raise AssertionError(f"Unexpected GitHub command: {arguments}")
        return ""


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / "backend").mkdir()
        (self.root / "backend/Cargo.toml").write_text('[package]\nversion = "0.1.1"\n', encoding="utf-8")
        (self.root / "docs/releases").mkdir(parents=True)
        (self.root / "docs/releases/v0.1.1.md").write_text("# Document Indexer 0.1.1\n", encoding="utf-8")
        (self.root / "README.md").write_text("# Document Indexer\n", encoding="utf-8")
        self.assets = self.root / "assets"
        self.assets.mkdir()
        for target in package_release.PLATFORMS:
            (self.assets / package_release.archive_name("0.1.1", target)).write_bytes(target.encode())

    def publish(self, github):
        return publish_release.publish(github, self.root, self.assets, COMMIT)

    def test_archives_include_documentation_and_unix_execute_permissions(self):
        binary = self.root / "binary"
        binary.write_bytes(b"native executable")
        result = subprocess.CompletedProcess([], 0, "document-indexer 0.1.1\n", "")
        native = package_release.native_platform()
        targets = (native,) if native.startswith("windows-") else package_release.PLATFORMS
        with patch("package_release.subprocess.run", return_value=result) as run:
            for target in targets:
                archive = package_release.package_release(self.root, binary, target, self.root / "packages")
                if target.startswith("windows-"):
                    with zipfile.ZipFile(archive) as source:
                        names = source.namelist()
                        self.assertIn("document-indexer.exe", names)
                else:
                    with tarfile.open(archive) as source:
                        names = source.getnames()
                        self.assertTrue(source.getmember("document-indexer").mode & 0o100)
                self.assertIn("README.md", names)
                self.assertIn("docs/releases/v0.1.1.md", names)
            self.assertEqual(run.call_count, len(targets))
            for call in run.call_args_list:
                self.assertEqual(call.args[0][1:], ["--version"])

    def test_wrong_executable_version_does_not_produce_an_archive(self):
        binary = self.root / "binary"
        binary.write_bytes(b"native executable")
        result = subprocess.CompletedProcess([], 0, "document-indexer 0.0.1\n", "")
        with patch("package_release.subprocess.run", return_value=result):
            with self.assertRaisesRegex(RuntimeError, "Expected"):
                package_release.package_release(self.root, binary, package_release.native_platform(), self.root / "packages")
        self.assertEqual(list((self.root / "packages").iterdir()), [])

    def test_checksums_cover_exactly_three_archives(self):
        assets = publish_release.release_assets(self.assets, "0.1.1")
        self.assertEqual(len(assets), 4)
        lines = assets[-1].read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(lines), 3)
        for line in lines:
            digest, filename = line.split("  ")
            self.assertEqual(digest, publish_release.sha256(self.assets / filename))

    def test_publish_creates_a_draft_uploads_then_publishes(self):
        github = FakeGitHub()
        self.assertEqual(self.publish(github), "published")
        self.assertEqual([command[1] for command in github.commands], ["create", "upload", "edit"])
        self.assertEqual(len(github.current["assets"]), 4)
        self.assertEqual(github.tag, COMMIT)
        self.assertFalse(github.current["draft"])

    def test_public_release_is_kept_unchanged(self):
        github = FakeGitHub({"draft": False}, OTHER_COMMIT)
        self.assertEqual(self.publish(github), "already-published")
        self.assertEqual(github.commands, [])
        self.assertEqual(github.tag, OTHER_COMMIT)

    def test_different_commit_tag_is_rejected(self):
        github = FakeGitHub(tag=OTHER_COMMIT)
        with self.assertRaisesRegex(RuntimeError, "different commit"):
            self.publish(github)
        self.assertEqual(github.commands, [])

    def test_different_commit_draft_is_rejected(self):
        github = FakeGitHub({"draft": True, "target_commitish": OTHER_COMMIT})
        with self.assertRaisesRegex(RuntimeError, "different commit"):
            self.publish(github)
        self.assertEqual(github.commands, [])

    def test_partial_upload_can_resume_for_the_same_commit(self):
        github = FakeGitHub()
        github.interrupt_upload = True
        with self.assertRaisesRegex(RuntimeError, "Upload interrupted"):
            self.publish(github)
        self.assertTrue(github.current["draft"])
        github.interrupt_upload = False
        self.assertEqual(self.publish(github), "published")
        self.assertEqual([command[1] for command in github.commands].count("create"), 1)
        self.assertEqual(len(github.current["assets"]), 4)

    def test_incomplete_asset_keeps_release_draft(self):
        github = FakeGitHub()
        github.corrupt_upload = True
        with self.assertRaisesRegex(RuntimeError, "not uploaded completely"):
            self.publish(github)
        self.assertTrue(github.current["draft"])
        self.assertNotIn("edit", [command[1] for command in github.commands])

    def test_tag_is_checked_again_before_publishing(self):
        github = FakeGitHub()
        github.move_tag_after_upload = True
        with self.assertRaisesRegex(RuntimeError, "different commit"):
            self.publish(github)
        self.assertTrue(github.current["draft"])
        self.assertNotIn("edit", [command[1] for command in github.commands])

    def test_annotated_tags_resolve_to_their_commit(self):
        github = object.__new__(publish_release.GitHub)
        with patch.object(github, "api", side_effect=[
            {"object": {"type": "tag", "sha": OTHER_COMMIT}},
            {"object": {"type": "commit", "sha": COMMIT}},
        ]):
            self.assertEqual(github.tag_commit("v0.1.1"), COMMIT)


if __name__ == "__main__":
    unittest.main()
