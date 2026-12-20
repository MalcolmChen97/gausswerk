#!/usr/bin/env bash
# Formats the workspace as `cargo fmt --all` does, and the guests outside it
# (`plugins/*`, sandboxed plugins built for wasm32-wasip2), then groups each block of imports
# (std, other crates, then this crate's `self::`, `super::` and `crate::`) and merges
# them per module. Those two options are nightly-only, so they're passed here rather than
# in a rustfmt.toml, where stable rustfmt would warn about them on every run. rustfmt can't
# tell a child module from a crate, so a path into one is written `self::child::..`.
#
#   scripts/fmt.sh           # format
#   scripts/fmt.sh --check   # what CI, check.sh and the pre-commit hook check
#
# Both rustfmts run: editors format with the stable one, which has to leave the nightly's
# output as it is. The nightly is pinned, as rust-toolchain.toml pins stable, so a new
# nightly's rustfmt can't fail CI on code that passed here; it's installed on first use
# (rustc, cargo and rustfmt only).
set -euo pipefail
cd "$(dirname "$0")/.."

nightly=nightly-2026-10-29
imports=group_imports=StdExternalCrate,imports_granularity=Module

check=()
case "${1:-}" in
  --check) check=(--check) ;;
  "") ;;
  *) echo "usage: scripts/fmt.sh [--check]" >&2; exit 2 ;;
esac

if ! rustup run "$nightly" rustfmt --version >/dev/null 2>&1; then
  echo "fmt.sh: installing $nightly's rustfmt, for the imports' grouping" >&2
  rustup toolchain install "$nightly" --profile minimal --component rustfmt >&2
fi
cargo fmt --all "${check[@]}"
cargo "+$nightly" fmt --all "${check[@]}" -- --config "$imports"
for manifest in plugins/*/Cargo.toml; do
  cargo fmt --manifest-path "$manifest" "${check[@]}"
  cargo "+$nightly" fmt --manifest-path "$manifest" "${check[@]}" -- --config "$imports"
done
