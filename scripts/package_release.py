#!/usr/bin/env python3
"""Create and verify a native DocumentIndexer distribution."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile


PLATFORMS = ("windows-x64", "linux-x64", "macos-arm64")
PROJECT_ROOT = Path(__file__).resolve().parent.parent


def read_version(root: Path) -> str:
    with (root / "backend/Cargo.toml").open("rb") as source:
        version = tomllib.load(source)["package"]["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?", version):
        raise ValueError(f"Unsupported package version: {version!r}")
    return version


def native_platform() -> str:
    system = {"Windows": "windows", "Linux": "linux", "Darwin": "macos"}.get(
        platform.system()
    )
    machine = platform.machine().lower()
    architecture = {"amd64": "x64", "x86_64": "x64", "arm64": "arm64", "aarch64": "arm64"}.get(machine)
    target = f"{system}-{architecture}"
    if target not in PLATFORMS:
        raise ValueError(f"Unsupported native platform: {platform.system()} / {machine}")
    return target


def archive_name(version: str, target: str) -> str:
    if target not in PLATFORMS:
        raise ValueError(f"Unsupported release platform: {target}")
    extension = ".zip" if target.startswith("windows-") else ".tar.gz"
    return f"document-indexer-{version}-{target}{extension}"


def verify_archive(archive: Path, target: str, version: str) -> None:
    with tempfile.TemporaryDirectory(prefix="document-indexer-verify-") as temporary:
        destination = Path(temporary)
        if target.startswith("windows-"):
            with zipfile.ZipFile(archive) as package:
                package.extractall(destination)
            executable = destination / "document-indexer.exe"
        else:
            with tarfile.open(archive, "r:gz") as package:
                package.extractall(destination, filter="data")
            executable = destination / "document-indexer"
            if not executable.stat().st_mode & stat.S_IXUSR:
                raise RuntimeError("The archived executable is missing its execute permission")
        if not (destination / "README.md").is_file() or not (destination / "docs").is_dir():
            raise RuntimeError("The release archive must include README.md and docs/")
        result = subprocess.run(
            [str(executable), "--version"],
            check=True,
            capture_output=True,
            text=True,
            cwd=destination,
            timeout=30,
        )
        expected = f"document-indexer {version}"
        if result.stdout.strip() != expected:
            raise RuntimeError(f"Expected {expected!r}, received {result.stdout.strip()!r}")


def package_release(root: Path, binary: Path, target: str, output: Path) -> Path:
    version = read_version(root)
    if not binary.is_file():
        raise FileNotFoundError(f"Native executable does not exist: {binary}")
    output.mkdir(parents=True, exist_ok=True)
    archive = output / archive_name(version, target)
    with tempfile.TemporaryDirectory(prefix="document-indexer-package-") as temporary:
        staging = Path(temporary) / "contents"
        staging.mkdir()
        executable = staging / ("document-indexer.exe" if target.startswith("windows-") else "document-indexer")
        shutil.copy2(binary, executable)
        if not target.startswith("windows-"):
            executable.chmod(executable.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        shutil.copy2(root / "README.md", staging / "README.md")
        shutil.copytree(root / "docs", staging / "docs")
        candidate = Path(temporary) / archive.name
        if target.startswith("windows-"):
            with zipfile.ZipFile(candidate, "w", compression=zipfile.ZIP_DEFLATED) as package:
                for source in sorted(staging.rglob("*")):
                    package.write(source, source.relative_to(staging).as_posix())
        else:
            with tarfile.open(candidate, "w:gz", format=tarfile.PAX_FORMAT) as package:
                for source in sorted(staging.iterdir()):
                    package.add(source, arcname=source.name)
        verify_archive(candidate, target, version)
        shutil.copyfile(candidate, archive)
    return archive


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=PLATFORMS)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--output-dir", type=Path, default=PROJECT_ROOT / "artifact")
    args = parser.parse_args()
    host = native_platform()
    target = args.platform or host
    if target != host:
        parser.error(f"The {target} package must be built and verified on {target}; this host is {host}")
    binary = args.binary or PROJECT_ROOT / "target/release" / ("document-indexer.exe" if os.name == "nt" else "document-indexer")
    archive = package_release(PROJECT_ROOT, binary.resolve(), target, args.output_dir.resolve())
    print(f"Packaged and verified {archive}")


if __name__ == "__main__":
    main()
