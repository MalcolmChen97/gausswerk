#!/usr/bin/env bash
# Compares what plugins build against with the last release's: the plugin API
# (gw-plugin-api, its part gw-plugin-headless, gw-plugin-kit), the app as a library (gausswerk), the session their tests
# run on (gw-session) and the crates of ours the API re-exports (gw-core, gw-maths), each
# checked itself as cargo-semver-checks (`cargo install cargo-semver-checks --locked`)
# doesn't look into re-exports, and the versions of the others it re-exports (egui, glam,
# ...), whose types plugins' code uses. While at 0.x a minor release may break plugins
# (docs/plugins.md, "Across releases"), but CHANGELOG.md must say so: a breaking change
# passes only with a "**Breaking: ...**" line under "Unreleased". Run by scripts/check.sh
# and CI.
#
# It can't tell which breaking line goes with which change, so once Unreleased has one,
# a second breaking change passes too: its report still prints, so read it.
set -euo pipefail
cd "$(dirname "$0")/.."

tag=$(git describe --tags --abbrev=0 --match 'v*')
report=$(mktemp)
trap 'rm -f "$report"' EXIT

# A library newer than the release has nothing to compare with.
packages=()
for crate in gausswerk gw-plugin-api gw-plugin-headless gw-plugin-kit gw-session gw-core gw-maths; do
  if git cat-file -e "$tag:crates/$crate/src/lib.rs" 2>/dev/null; then
    packages+=(--package "$crate")
  fi
done

# The crates of others the API re-exports, by its `pub use` lines, each with the part of
# its version that breaks (0.36 of 0.36.2, 1 of 1.0.229), read from manifests on stdin.
others=$(sed -nE 's/^pub use ([a-z_]+)[:;].*/\1/p' crates/gw-plugin-api/src/lib.rs \
  | tr _ - | grep -v '^gw-' | sort -u)
versions() {
  sed -nE 's/^([a-z_-]+) = .*"([0-9]+)\.([0-9]+)[^"]*".*/\1 \2 \3/p' | tr _ - \
    | awk '{ print $1, ($2 == "0" ? "0." $3 : $2) }' | sort -u \
    | grep -E "^($(paste -sd '|' <<<"$others")) "
}
manifests=(Cargo.toml crates/gw-plugin-api/Cargo.toml)
now=$(cat "${manifests[@]}" | versions)
then=$(for m in "${manifests[@]}"; do git show "$tag:$m"; done | versions)

echo "Plugin API since $tag:"
checked=true
cargo semver-checks "${packages[@]}" --baseline-rev "$tag" 2>&1 | tee "$report" || checked=false
if [ "$now" != "$then" ]; then
  echo "Crates the API re-exports, at other versions (< then, > now):"
  diff <(echo "$then") <(echo "$now") | grep '^[<>]' || true
elif $checked; then
  exit 0
fi
# Breaking changes are reported as failed lints; anything else (a build that fails)
# fails here as it is.
if ! $checked && ! grep -q "^--- failure" "$report"; then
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
