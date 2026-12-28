#!/usr/bin/env bash
# Runs Gausswerk's own lint rules (`lints/`: each lint's doc says what it asks, why, and what
# to do instead) on the workspace with dylint, as clippy runs its own.
#
#   scripts/lints.sh          # lint the workspace
#   scripts/lints.sh --web    # lint the web app, for the code only the web's build has
#   scripts/lints.sh --test   # the lints' own tests, on the code in lints/ui_tests
#
# Needs `cargo install --locked cargo-dylint dylint-link`. The lints are built on the nightly
# scripts/nightly.sh pins, whose compiler this installs on first use.
set -euo pipefail
cd "$(dirname "$0")/.."

source scripts/nightly.sh

toolchain=lints/rust-toolchain.toml
made="# Made by scripts/lints.sh from the nightly scripts/nightly.sh pins: change it there.
[toolchain]
channel = \"$nightly\"
components = [\"llvm-tools-preview\", \"rustc-dev\"]"
if [ "$(tr -d '\r' <"$toolchain")" != "$made" ]; then
  echo "$made" >"$toolchain"
  echo "lints.sh: remade $toolchain for $nightly. Set clippy_utils in lints/Cargo.toml to" \
    "clippy's revision for it, and run this again." >&2
  exit 1
fi

installed=$(rustup component list --toolchain "$nightly" --installed 2>/dev/null) || installed=
if [[ "$installed" != *rustc-dev* || "$installed" != *llvm-tools* ]]; then
  echo "lints.sh: installing $nightly with its compiler's crates, to build the lints" >&2
  rustup toolchain install "$nightly" --profile minimal --component rustc-dev,llvm-tools \
    --no-self-update >&2
fi

if [ "${1:-}" = --test ]; then
  # Under target/, where CI caches it.
  target=$PWD/target/lints
  cd lints
  CARGO_TARGET_DIR=$target exec cargo test --locked
fi
# `unknown_lints`: the workspace allows it, as only dylint knows these lints' names.
export DYLINT_RUSTFLAGS="-D warnings -D unknown_lints"
if [ "${1:-}" = --web ]; then
  # For what rebuilding std needs, as crates/gausswerk/web.sh does. Not through that script,
  # whose variables would have dylint build the lints for the web too.
  if [[ "$installed" != *rust-src* || "$installed" != *rust-std-wasm32-unknown-unknown* ]]; then
    echo "lints.sh: installing $nightly with rust-src, to rebuild std" >&2
    rustup toolchain install "$nightly" --profile minimal --component rust-src \
      --target wasm32-unknown-unknown --no-self-update >&2
  fi
  exec cargo dylint --all -- -p gausswerk --features wasm-plugins,automation \
    --target wasm32-unknown-unknown -Zbuild-std=std,panic_abort
fi
# With the app's optional features, whose code no other run lints.
exec cargo dylint --all -- --workspace --all-targets \
  --features gausswerk/wasm-plugins,gausswerk/automation
