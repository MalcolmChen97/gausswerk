#!/usr/bin/env bash
# Runs trunk on the threaded web build: Web Workers sharing the wasm memory
# run background jobs, file reading and saving, and their parallel loops
# (the gw-threads crate). It needs a nightly toolchain with rust-src, to
# rebuild std with atomics: the one scripts/nightly.sh pins, which it installs
# on first use, with clippy for CI's check of this build.
#
# Use it like trunk (in Git Bash on Windows); it runs from the repository
# root, whose Trunk.toml sends the isolation headers:
#
#   crates/gausswerk/trunk-threads.sh serve --open
#   crates/gausswerk/trunk-threads.sh build --release --public-url ./
#
# or, with `cargo` in place of trunk's command, runs cargo with its settings:
#
#   crates/gausswerk/trunk-threads.sh cargo clippy -p gausswerk --target wasm32-unknown-unknown
set -euo pipefail

cd "$(dirname "$0")/../.."
source scripts/nightly.sh
installed=$(rustup component list --toolchain "$nightly" --installed 2>/dev/null) || installed=
if [[ "$installed" != *clippy-* || "$installed" != *rust-src* ||
  "$installed" != *rust-std-wasm32-unknown-unknown* ]]; then
  echo "trunk-threads.sh: installing $nightly with rust-src, to rebuild std" >&2
  rustup toolchain install "$nightly" --profile minimal --component rust-src,clippy \
    --target wasm32-unknown-unknown --no-self-update >&2
fi
export RUSTUP_TOOLCHAIN="$nightly"
export CARGO_UNSTABLE_BUILD_STD=std,panic_abort
# These replace .cargo/config.toml's flags for the target, so its getrandom
# setting is repeated. The linker arguments make the memory shared, imported
# (each worker instantiates the module on the page's memory) and allowed to
# grow to 4 GB, wasm32's limit; wasm-bindgen sets up each thread's
# thread-locals with the exports.
flags=(
  --cfg 'getrandom_backend="wasm_js"'
  -C target-feature=+atomics,+bulk-memory
  -C link-arg=--shared-memory
  -C link-arg=--import-memory
  -C link-arg=--max-memory=4294967296
  -C link-arg=--export=__wasm_init_tls
  -C link-arg=--export=__tls_size
  -C link-arg=--export=__tls_align
  -C link-arg=--export=__tls_base
)
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="${flags[*]}"
# Apart from the other builds, which use other flags (switching would
# rebuild everything each time).
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/web-threads}"

command="$1"
shift
if [ "$command" = cargo ]; then
  exec cargo "$@"
fi
exec trunk "$command" crates/gausswerk/index-threads.html "$@"
