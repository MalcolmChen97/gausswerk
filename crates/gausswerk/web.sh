#!/usr/bin/env bash
# Runs trunk on the web app. Its Web Workers share the wasm memory (the
# gw-threads crate), which needs std built with atomics, so a nightly
# toolchain with rust-src: the one scripts/nightly.sh pins, which this
# installs on first use, with clippy for CI's check of the web build. The
# compiler's settings are in .cargo/config.toml.
#
# Use it like trunk (in Git Bash on Windows); it runs from the repository
# root, whose Trunk.toml names the page and sends the isolation headers:
#
#   crates/gausswerk/web.sh serve --open
#   crates/gausswerk/web.sh build --release --public-url ./
#
# or, with `cargo` in place of trunk's command, runs cargo for the web:
#
#   crates/gausswerk/web.sh cargo clippy -p gausswerk
set -euo pipefail

cd "$(dirname "$0")/../.."
source scripts/nightly.sh
installed=$(rustup component list --toolchain "$nightly" --installed 2>/dev/null) || installed=
if [[ "$installed" != *clippy-* || "$installed" != *rust-src* ||
  "$installed" != *rust-std-wasm32-unknown-unknown* ]]; then
  echo "web.sh: installing $nightly with rust-src, to rebuild std" >&2
  rustup toolchain install "$nightly" --profile minimal --component rust-src,clippy \
    --target wasm32-unknown-unknown --no-self-update >&2
fi
export RUSTUP_TOOLCHAIN="$nightly"
export CARGO_UNSTABLE_BUILD_STD=std,panic_abort
# Apart from the desktop's, so that a build of one doesn't wait for the other's.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/web}"

if [ "$1" = cargo ]; then
  # Not for trunk, which names the target itself.
  export CARGO_BUILD_TARGET=wasm32-unknown-unknown
  exec "$@"
fi
exec trunk "$@"
