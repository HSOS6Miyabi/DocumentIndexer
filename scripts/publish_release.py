#!/usr/bin/env python3
"""Publish verified native archives as a GitHub Release for a specific commit."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time

from package_release import PLATFORMS, PROJECT_ROOT, archive_name, read_version


VISIBILITY_TIMEOUT_SECONDS = 120


class ReleaseNotReady(RuntimeError):
    """The requested release state is not yet visible through the API."""


class GitHub:
    def __init__(self, repository: str):
        if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
            raise ValueError("A GitHub repository must use the OWNER/REPOSITORY format")
        self.repository = repository
        self.environment = dict(os.environ)
        token = self.environment.get("GITHUB_TOKEN") or self.environment.get("GH_TOKEN")
        if not token:
            raise ValueError("GITHUB_TOKEN or GH_TOKEN is required")
        self.environment["GH_TOKEN"] = token

    def run(self, *arguments: str, missing_ok: bool = False, timeout: float = 600) -> str | None:
        result = subprocess.run(
            ["gh", *arguments],
            capture_output=True,
            text=True,
            env=self.environment,
            timeout=timeout,
        )
        if result.returncode:
            if missing_ok and "(HTTP 404)" in result.stderr:
                return None
            raise RuntimeError(f"GitHub command failed: {result.stderr.strip() or result.stdout.strip()}")
        return result.stdout

    def api(self, endpoint: str, *, missing_ok: bool = False):
        value = self.run("api", f"repos/{self.repository}/{endpoint}", missing_ok=missing_ok, timeout=30)
        return None if value is None else json.loads(value)

    def release(self, tag: str):
        pages = json.loads(self.run("api", "--paginate", "--slurp", f"repos/{self.repository}/releases?per_page=100", timeout=30) or "[]")
        matches = [release for page in pages for release in page if release["tag_name"] == tag]
        if len(matches) > 1:
            raise RuntimeError(f"Multiple releases exist for {tag}")
        return matches[0] if matches else None

    def tag_commit(self, tag: str) -> str | None:
        reference = self.api(f"git/ref/tags/{tag}", missing_ok=True)
        if reference is None:
            return None
        target = reference["object"]
        visited = set()
        while target["type"] == "tag":
            if target["sha"] in visited or len(visited) >= 16:
                raise RuntimeError(f"Cannot resolve annotated tag {tag}")
            visited.add(target["sha"])
            target = self.api(f"git/tags/{target['sha']}")["object"]
        if target["type"] != "commit":
            raise RuntimeError(f"Tag {tag} does not point to a commit")
        return target["sha"]


def sha256(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def release_assets(directory: Path, version: str) -> list[Path]:
    archives = [directory / archive_name(version, target) for target in PLATFORMS]
    for archive in archives:
        if not archive.is_file() or archive.stat().st_size == 0:
            raise FileNotFoundError(f"Release archive is missing or empty: {archive}")
    checksums = directory / "SHA256SUMS.txt"
    checksums.write_text(
        "".join(f"{sha256(archive)}  {archive.name}\n" for archive in sorted(archives)),
        encoding="utf-8",
        newline="\n",
    )
    return [*archives, checksums]


def assert_draft_target(release, tag_commit: str | None, commit: str) -> None:
    if not release["draft"]:
        raise RuntimeError("The release has already been published")
    if release["target_commitish"] != commit or tag_commit not in (None, commit):
        raise RuntimeError("The existing release draft belongs to a different commit")


def wait_for_visibility(description: str, read_state):
    deadline = time.monotonic() + VISIBILITY_TIMEOUT_SECONDS
    delay = 1.0
    while True:
        try:
            return read_state()
        except ReleaseNotReady as pending:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise RuntimeError(f"Timed out waiting for {description}: {pending}") from pending
            print(f"Waiting for {description}: {pending}", flush=True)
            time.sleep(min(delay, remaining))
            delay = min(delay * 2, 5.0)


def expected_release(github: GitHub, tag: str, commit: str):
    current = github.release(tag)
    tag_commit = github.tag_commit(tag)
    if tag_commit not in (None, commit):
        raise RuntimeError(f"Tag {tag} belongs to a different commit")
    if current is None:
        raise ReleaseNotReady(f"Release {tag} is not visible")
    if current["target_commitish"] != commit:
        raise RuntimeError(f"Release {tag} belongs to a different commit")
    return current, tag_commit


def visible_draft(github: GitHub, tag: str, commit: str):
    current, tag_commit = expected_release(github, tag, commit)
    assert_draft_target(current, tag_commit, commit)
    return current


def visible_assets(github: GitHub, tag: str, commit: str, expected: dict):
    current = visible_draft(github, tag, commit)
    uploaded = {asset["name"]: asset for asset in current["assets"]}
    pending = []
    for name, (size, digest) in expected.items():
        remote = uploaded.get(name)
        if remote is None:
            pending.append(f"{name} is not visible")
            continue
        if remote.get("digest") and remote["digest"] != digest:
            raise RuntimeError(f"Release asset checksum does not match: {name}")
        if remote.get("state") != "uploaded" or remote.get("size") != size:
            pending.append(f"Release asset was not uploaded completely: {name}")
        elif not remote.get("digest"):
            pending.append(f"The checksum for {name} is not visible")
    if pending:
        raise ReleaseNotReady("; ".join(pending))
    return current


def visible_public_release(github: GitHub, tag: str, commit: str):
    current, tag_commit = expected_release(github, tag, commit)
    if current["draft"]:
        raise ReleaseNotReady(f"Release {tag} is still shown as a draft")
    if tag_commit is None:
        raise ReleaseNotReady(f"Tag {tag} is not visible")
    return current


def publish(github: GitHub, root: Path, directory: Path, commit: str) -> str:
    if not re.fullmatch(r"[0-9a-fA-F]{40}", commit):
        raise ValueError("The release target must be a full 40-character Git commit SHA")
    commit = commit.lower()
    version = read_version(root)
    tag = f"v{version}"
    existing = github.release(tag)
    if existing and not existing["draft"]:
        print(f"Release {tag} is already public; keeping its tag and assets unchanged")
        return "already-published"
    tag_commit = github.tag_commit(tag)
    if tag_commit is not None and tag_commit != commit:
        raise RuntimeError(f"Tag {tag} belongs to a different commit")
    if existing:
        assert_draft_target(existing, tag_commit, commit)
    notes = root / "docs/releases" / f"{tag}.md"
    if not notes.is_file() or not notes.read_text(encoding="utf-8").strip():
        raise FileNotFoundError(f"Release notes are missing or empty: {notes}")
    assets = release_assets(directory, version)
    expected_assets = {
        asset.name: (asset.stat().st_size, f"sha256:{sha256(asset)}") for asset in assets
    }
    if existing is None:
        github.run(
            "release", "create", tag, "--repo", github.repository,
            "--draft", "--target", commit, "--title", f"DocumentIndexer {version}",
            "--notes-file", str(notes),
        )
    wait_for_visibility(f"release draft {tag}", lambda: visible_draft(github, tag, commit))
    github.run("release", "upload", tag, *map(str, assets), "--repo", github.repository, "--clobber")
    wait_for_visibility(
        f"uploaded assets for {tag}",
        lambda: visible_assets(github, tag, commit, expected_assets),
    )
    github.run(
        "release", "edit", tag, "--repo", github.repository,
        "--draft=false", "--target", commit, "--notes-file", str(notes),
        "--title", f"DocumentIndexer {version}", "--latest",
    )
    published = wait_for_visibility(
        f"public release and tag {tag}",
        lambda: visible_public_release(github, tag, commit),
    )
    print(f"Published {tag}: {published['html_url']}")
    return "published"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets-dir", type=Path, required=True)
    parser.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY"))
    parser.add_argument("--commit", default=os.environ.get("GITHUB_SHA"))
    args = parser.parse_args()
    if not args.repository or not args.commit:
        parser.error("--repository and --commit, or GITHUB_REPOSITORY and GITHUB_SHA, are required")
    publish(GitHub(args.repository), PROJECT_ROOT, args.assets_dir.resolve(), args.commit)


if __name__ == "__main__":
    main()
