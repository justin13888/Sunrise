#!/usr/bin/env bash
# Print the build settings that stamp an Apple build with the commit it came from.
#
#   tools/apple-build-stamp.sh
#
# prints two `xcodebuild` setting assignments, one per line:
#
#   CURRENT_PROJECT_VERSION=<git rev-list --count HEAD>
#   SUNRISE_COMMIT=<full hash>[-dirty]
#
# for a caller to pass on its `xcodebuild` line (`apps/apple/project.yml` says
# what reads them). `-dirty` means tracked files differ from HEAD; untracked
# files do not count, as for the Rust build stamp (`crates/sunrise-build-stamp`).
# `SUNRISE_BUILD_COMMIT`, when set, replaces the hash, as it does there.
#
# The build number is the commit count so that it only grows along a branch,
# and a local build and a release built from the same commit agree: Sparkle
# compares `CFBundleVersion`, and must never offer a build older than the one
# installed. A shallow clone has no such count (it would print the depth), so
# the script refuses one rather than print a number that goes backwards.
set -euo pipefail
die() { echo "apple-build-stamp: $*" >&2; exit 1; }

cd "$(dirname "$0")/.."
git rev-parse --git-dir >/dev/null 2>&1 || die "not a git checkout, so there is no commit count."
[ "$(git rev-parse --is-shallow-repository)" = false ] \
  || die "this clone is shallow, so its commit count is not the build number. Fetch the whole history (actions/checkout: fetch-depth: 0)."

count="$(git rev-list --count HEAD)"
if [ -n "${SUNRISE_BUILD_COMMIT:-}" ]; then
  commit="$SUNRISE_BUILD_COMMIT"
else
  commit="$(git rev-parse HEAD)"
  if [ -n "$(git --no-optional-locks status --porcelain --untracked-files=no)" ]; then
    commit="$commit-dirty"
  fi
fi
echo "CURRENT_PROJECT_VERSION=$count"
echo "SUNRISE_COMMIT=$commit"
