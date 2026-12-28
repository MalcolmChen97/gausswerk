#!/usr/bin/env bash
# What an editor runs on save to show clippy's findings and those of Gausswerk's own lints
# (`lints/`) in the code: both, as cargo's JSON on stdout. .vscode/settings.json has
# rust-analyzer call it for each of its projects, through git (the reason is there).
#
# Without dylint (see scripts/lints.sh), and in the plugins outside the workspace, which
# those lints aren't about, it's clippy alone.
set -uo pipefail
# git runs an alias from the repository's root, and gives the folder it was called in.
cd "${GIT_PREFIX:-.}" || exit

failed=0
json=--message-format=json-diagnostic-rendered-ansi
# rust-analyzer's own folder (`rust-analyzer.cargo.targetDir` in .vscode/settings.json has why).
CARGO_TARGET_DIR=target/rust-analyzer \
  cargo clippy --workspace --all-targets --keep-going "$json" || failed=1
if [ -z "${GIT_PREFIX:-}" ] && command -v cargo-dylint >/dev/null && command -v dylint-link >/dev/null; then
  # As scripts/lints.sh runs it, so that neither builds again what the other has.
  cargo dylint --all -- --workspace --all-targets \
    --features gausswerk/wasm-plugins,gausswerk/automation --keep-going "$json" || failed=1
fi
exit "$failed"
