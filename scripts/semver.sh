#!/usr/bin/env bash
# Compares the plugin API (gw-plugin-api, gw-plugin-kit) with the last release's, with
# cargo-semver-checks (`cargo install cargo-semver-checks --locked`). While at 0.x a
# minor release may break plugins (docs/plugins.md, "Across releases"), but CHANGELOG.md
# must say so: a breaking change passes only with a "**Breaking: ...**" line under
# "Unreleased". Run by scripts/check.sh and CI.
#
# It can't tell which breaking line goes with which change, so once Unreleased has one,
# a second breaking change passes too: its report still prints, so read it.
set -euo pipefail
cd "$(dirname "$0")/.."

tag=$(git describe --tags --abbrev=0 --match 'v*')
report=$(mktemp)
trap 'rm -f "$report"' EXIT

echo "Plugin API since $tag:"
if cargo semver-checks --package gw-plugin-api --package gw-plugin-kit \
  --baseline-rev "$tag" 2>&1 | tee "$report"; then
  exit 0
fi
# Breaking changes are reported as failed lints; anything else (a build that fails)
# fails here as it is.
if ! grep -q "^--- failure" "$report"; then
  echo "semver.sh: cargo-semver-checks failed without a report" >&2
  exit 1
fi
unreleased=$(awk '/^## Unreleased/ { on = 1; next } /^## / { on = 0 } on' CHANGELOG.md)
if grep -q '\*\*Breaking' <<<"$unreleased"; then
  echo "(breaking changes since $tag, which CHANGELOG.md's Unreleased notes)"
  exit 0
fi
echo "semver.sh: the plugin API breaks plugins built against $tag (above), and" >&2
echo "CHANGELOG.md doesn't say so: add a \"**Breaking: ...**\" line under Unreleased," >&2
echo "Plugin API, saying what to change." >&2
exit 1
