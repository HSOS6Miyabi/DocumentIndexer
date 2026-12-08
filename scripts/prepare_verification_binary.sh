#!/usr/bin/env bash
# Select a verified Linux executable for model verification.
set -euo pipefail
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required}"
version=$(python -c 'import tomllib; print(tomllib.load(open("backend/Cargo.toml", "rb"))["package"]["version"])')
mkdir release-check
if [[ -n "${RELEASE_TAG:-}" ]]; then
  [[ "$RELEASE_TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
  version=${RELEASE_TAG#v}
  archive="document-indexer-$version-linux-x64.tar.gz"
  gh release download "$RELEASE_TAG" --repo "$GITHUB_REPOSITORY" --dir release-check --pattern "$archive" --pattern SHA256SUMS.txt
  (
    cd release-check
    awk -v file="$archive" '$2 == file { print; found++ } END { if (found != 1) exit 1 }' SHA256SUMS.txt | sha256sum --check --strict
  )
else
  commit=$(git rev-parse HEAD)
  run_id=${BUILD_RUN_ID:-}
  if [[ -z "$run_id" ]]; then
    run_id=$(gh run list --repo "$GITHUB_REPOSITORY" --workflow ci.yml --commit "$commit" --status success --limit 1 --json databaseId --jq '.[0].databaseId // empty')
  fi
  [[ "$run_id" =~ ^[0-9]+$ ]] || { echo "No successful CI build for $commit" >&2; exit 1; }
  gh api "repos/$GITHUB_REPOSITORY/actions/runs/$run_id" --jq '[.head_sha, .conclusion, .path] | @tsv' |
    awk -v commit="$commit" -F '\t' '$1 == commit && $2 == "success" && $3 == ".github/workflows/ci.yml" { ok = 1 } END { exit !ok }'
  archive="document-indexer-$version-linux-x64.tar.gz"
  gh run download "$run_id" --repo "$GITHUB_REPOSITORY" --name document-indexer-linux-x64-package --dir release-check
fi
cd release-check
tar -xzf "$archive"
[[ "$(./document-indexer --version)" == "document-indexer $version" ]]
