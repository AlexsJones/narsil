#!/usr/bin/env bash
# What a run of release.yml is, as outputs for its jobs: whether it publishes,
# and the version. Fails where a release was asked for that cannot be made.
set -euo pipefail

if [ "$GITHUB_REF_TYPE" = tag ]; then
  echo "publish=true"
  echo "version=${GITHUB_REF_NAME#v}"
elif [ "${PUBLISH:-}" != true ]; then
  echo "publish=false"
  echo "version=$(git describe --tags --abbrev=0 | sed 's/^v//')-rehearsal"
else
  if [ "$GITHUB_REF" != refs/heads/main ]; then
    echo "::error::a release is made from main, not ${GITHUB_REF#refs/heads/}" >&2
    exit 1
  fi
  version=$(sed -n 's/^version = "\([0-9][0-9.]*\)"$/\1/p' Cargo.toml | head -n 1)
  if [ -z "$version" ]; then
    echo "::error::Cargo.toml has no version to release" >&2
    exit 1
  fi
  # The same commit again is a release that failed halfway being taken up again.
  tagged=$(git rev-parse -q --verify "refs/tags/v$version^{commit}" || true)
  if [ -n "$tagged" ] && [ "$tagged" != "$(git rev-parse HEAD)" ]; then
    echo "::error::v$version is released already: put the next version in Cargo.toml" >&2
    exit 1
  fi
  echo "publish=true"
  echo "version=$version"
fi
