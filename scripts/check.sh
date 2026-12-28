#!/usr/bin/env bash
# Runs what CI (.github/workflows/ci.yml) runs, so a change that passes here
# passes there; the quick ones first, which CI can't do as it checks
# dependencies before building. Keep the two in step: a step added to CI goes
# here too.
#
#   scripts/check.sh            # all of CI's steps
#   scripts/check.sh quick      # formatting, clippy and Gausswerk's own lints on the workspace only
#   scripts/check.sh --no-gpu   # GPU tests skip, as on CI (while training, say)
#
# Windows can run out of virtual memory on a full build (os error 1455):
# CARGO_BUILD_JOBS=4 scripts/check.sh
set -euo pipefail
cd "$(dirname "$0")/.."

mode=ci
for arg in "$@"; do
  case "$arg" in
    quick) mode=quick ;;
    --no-gpu) export WGPU_BACKEND=metal ;; # a backend no test finds, as on CI
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

step() {
  echo
  echo "== $1"
  shift
  local start=$SECONDS
  "$@"
  echo "-- $((SECONDS - start)) s"
}

step "Formatting" scripts/fmt.sh --check
# Cargo's own warnings fail it too, which `-D warnings` leaves: a crate without
# `[lints] workspace = true`, say.
step "Clippy" env CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets -- -D warnings
if command -v cargo-dylint >/dev/null && command -v dylint-link >/dev/null; then
  dylint=true
  step "Gausswerk's own lints" scripts/lints.sh
else
  dylint=false
  echo; echo "== dylint not installed: skipping Gausswerk's own lints (scripts/lints.sh)"
fi
[ "$mode" = quick ] && { echo; echo "quick checks passed"; exit 0; }

if $dylint; then
  step "Tests, Gausswerk's own lints" scripts/lints.sh --test
fi
step "Clippy, the app with its optional features" \
  cargo clippy -p gausswerk --all-targets --features wasm-plugins,automation -- -D warnings
step "Clippy, the web build" \
  crates/gausswerk/web.sh cargo clippy -p gausswerk --features wasm-plugins,automation -- -D warnings
if $dylint; then
  step "Gausswerk's own lints, the web build" scripts/lints.sh --web
fi
step "Clippy, sandboxed plugins on the web's engine (wcmp)" \
  cargo clippy -p gw-plugin-wasm --all-targets --features wcmp -- -D warnings
step "The app without its default features" cargo check -p gausswerk --no-default-features
# The sandboxed plugins outside the workspace: the SDK, the built-in ones, the examples.
# Built in one folder, as they have the same dependencies.
clippy_guests() {
  local manifest
  local -x CARGO_TARGET_DIR=target/guests
  for manifest in plugins/*/Cargo.toml; do
    cargo clippy --manifest-path "$manifest" --target wasm32-wasip2 -- -D warnings || return
  done
}
step "Clippy, the guests in plugins/" clippy_guests
# Their tests, built for this computer: what doesn't call the app runs without it.
test_guests() {
  local manifest
  local -x CARGO_TARGET_DIR=target/guests
  for manifest in plugins/*/Cargo.toml; do
    cargo test --quiet --manifest-path "$manifest" || return
  done
}
step "Tests, the guests in plugins/" test_guests
# Linux-only dependencies (Wayland's window decorations, say) that a Windows or
# macOS build never compiles, as CI does. A check, not clippy, and without the
# default features: it builds no C, so it needs no Linux compiler, which
# wasmtime (the sandbox the built-in Measure, say, runs in) does. The Linux-only
# dependencies are the window's, there either way. CI runs on Linux, so it has
# no step for this.
if [ "$(uname -s)" != Linux ]; then
  step "The app's Linux build" \
    cargo check -p gausswerk --target x86_64-unknown-linux-gnu --no-default-features
fi
# Links in doc comments to items that were renamed or moved. Into an empty folder: each crate,
# one after the other, rewrites the search index they share, which keeps what earlier runs left
# in it, so in a folder that's kept a crate takes longer with every run.
docs() {
  rm -rf "${CARGO_TARGET_DIR:-target}/doc"
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items \
    --features gausswerk/wasm-plugins
}
step "Docs' links" docs
step "Generated files are current" scripts/sync.sh --check
if command -v cargo-deny >/dev/null; then
  step "Dependency licenses, bans and sources" cargo deny check licenses bans sources
  # A warning on CI too, so a new advisory doesn't block every change.
  step "Dependency advisories" cargo deny check advisories || echo "(advisories: warning only)"
else
  echo; echo "== cargo-deny not installed: skipping the dependency checks"
fi
if command -v cargo-semver-checks >/dev/null; then
  step "The plugin API since the last release" scripts/semver.sh
else
  echo; echo "== cargo-semver-checks not installed: skipping the plugin API's check"
fi
step "Tests" cargo test --workspace --features gausswerk/wasm-plugins
step "Tests, sandboxed plugins on the web's engine (wcmp, natively)" \
  cargo test -p gw-plugin-wasm --features wcmp
echo
echo "all of CI's checks passed"
