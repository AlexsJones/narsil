#!/usr/bin/env bash
# What release-pr.yml is to propose, as outputs for its steps: `state`, and the
# `version` it is about. Where there is a release to propose, Cargo.toml and
# Cargo.lock are left saying the next version, for the workflow to commit.
#
#   propose   there are commits since the last release: `version` is the next one
#   pending   main already says a version that is not released yet
#   nothing   nothing has been merged since the last release
#
# The next version is the minor after the last (0.28.0, 0.29.0, ...), as every
# release so far has been. NEXT_VERSION names another: a patch, or 1.0.0.
set -euo pipefail

last=$(git describe --tags --abbrev=0 --match 'v[0-9]*')
current=$(sed -n 's/^version = "\([0-9][0-9.]*\)"$/\1/p' Cargo.toml | head -n 1)
if [ -z "$current" ]; then
  echo "::error::Cargo.toml has no version" >&2
  exit 1
fi
echo "last=$last"

if [ "$current" != "${last#v}" ]; then
  echo "state=pending"
  echo "version=$current"
  exit 0
fi
if [ "$(git rev-list --count "$last..HEAD")" = 0 ]; then
  echo "state=nothing"
  echo "version=$current"
  exit 0
fi

next=${NEXT_VERSION:-}
next=${next#v}
if [ -z "$next" ]; then
  IFS=. read -r major minor _ <<<"$current"
  next="$major.$((minor + 1)).0"
fi
if ! [[ "$next" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "::error::$next is not a version: three numbers, as in 0.30.0" >&2
  exit 1
fi
if git rev-parse -q --verify "refs/tags/v$next" >/dev/null; then
  echo "::error::v$next is released already" >&2
  exit 1
fi

# The package's own version, in both files, and no other crate's that happens to match.
NEXT=$next perl -0pi -e 's/(\[package\]\nname = "narsil"\nversion = ")[^"]+/$1$ENV{NEXT}/ or die "Cargo.toml: no version found\n"' Cargo.toml
NEXT=$next perl -0pi -e 's/(\[\[package\]\]\nname = "narsil"\nversion = ")[^"]+/$1$ENV{NEXT}/ or die "Cargo.lock: narsil not found\n"' Cargo.lock

echo "state=propose"
echo "version=$next"
