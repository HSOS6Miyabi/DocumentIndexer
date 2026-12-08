"""Exercise model verification binary selection with isolated GitHub CLI fixtures."""
from __future__ import annotations

import hashlib
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().with_name("prepare_verification_binary.sh")
COMMIT = "a" * 40


class VerificationBinaryTests(unittest.TestCase):
    def run_scenario(self, scenario: str, success: bool) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "backend").mkdir()
            (root / "backend/Cargo.toml").write_text('[package]\nversion="0.1.15"\n')
            (root / "bin").mkdir()
            (root / "fixtures").mkdir()
            is_release = scenario in ("release", "checksum-failure")
            version = "0.1.14" if is_release else "0.1.15"
            archive = f"document-indexer-{version}-linux-x64.tar.gz"
            binary_version = "0.0.0" if scenario == "wrong-version" else version
            content = f'#!/bin/sh\necho "document-indexer {binary_version}"\n'.encode()
            with tarfile.open(root / "fixtures" / archive, "w:gz") as package:
                entry = tarfile.TarInfo("document-indexer")
                entry.size = len(content)
                entry.mode = 0o755
                package.addfile(entry, io.BytesIO(content))
            digest = hashlib.sha256((root / "fixtures" / archive).read_bytes()).hexdigest()
            if scenario == "checksum-failure":
                digest = "0" * 64
            (root / "fixtures/SHA256SUMS.txt").write_text(f"{digest}  {archive}\n")
            gh = root / "bin/gh"
            gh.write_text("""#!/bin/bash
set -eu
case "$1 $2" in
  'run list') if [[ "$SCENARIO" != missing-run ]]; then echo 123; fi;;
  'run download'|'release download') cp fixtures/* release-check/;;
  'api repos/owner/repo/actions/runs/123') printf '%s\\t%s\\t%s\\n' "$MOCK_SHA" "$MOCK_CONCLUSION" "$MOCK_PATH";;
  *) exit 2;;
esac
""")
            gh.chmod(0o755)
            git = root / "bin/git"
            git.write_text(f"#!/bin/sh\necho {COMMIT}\n")
            git.chmod(0o755)
            environment = dict(
                os.environ,
                PATH=str(root / "bin") + os.pathsep + os.environ["PATH"],
                GITHUB_REPOSITORY="owner/repo",
                SCENARIO=scenario,
                BUILD_RUN_ID="" if is_release or scenario in ("manual", "missing-run") else "123",
                RELEASE_TAG="v0.1.14" if is_release else "",
                MOCK_SHA="b" * 40 if scenario == "wrong-commit" else COMMIT,
                MOCK_CONCLUSION="failure" if scenario == "failed-run" else "success",
                MOCK_PATH=".github/workflows/other.yml" if scenario == "wrong-workflow" else ".github/workflows/ci.yml",
            )
            result = subprocess.run(
                ["bash", str(SCRIPT)], cwd=root, env=environment,
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
            if success:
                self.assertTrue((root / "release-check/document-indexer").is_file())

    def test_successful_build_and_release_selection(self):
        for scenario in ("automatic", "manual", "release"):
            with self.subTest(scenario=scenario):
                self.run_scenario(scenario, True)

    def test_rejects_unverified_binaries(self):
        for scenario in ("wrong-commit", "failed-run", "wrong-workflow", "missing-run",
                         "checksum-failure", "wrong-version"):
            with self.subTest(scenario=scenario):
                self.run_scenario(scenario, False)


if __name__ == "__main__":
    unittest.main()
