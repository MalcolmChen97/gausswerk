#!/usr/bin/env bash
# Builds Measure, a sandboxed plugin the app embeds, into
# crates/gausswerk/plugins/measure.wasm, and lists the sources it was built
# from beside it (measure.sources: each file's git blob hash). The app's
# test `built_in_plugins_are_built_from_their_sources` compares that list
# with the sources as they are, so a change to the plugin, the SDK or the
# WIT file that isn't built fails it. The component itself isn't compared:
# its bytes differ from one rustc to the next.
#
#   plugins/measure/build.sh
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release --target wasm32-wasip2
out=../../crates/gausswerk/plugins
mkdir -p "$out"
cp target/wasm32-wasip2/release/gw_measure.wasm "$out/measure.wasm"
cd ../..
# The files the test lists too, in the same order.
git ls-files -co --exclude-standard -- plugins/measure plugins/sdk crates/gw-plugin-wasm/wit \
  | LC_ALL=C sort \
  | while read -r f; do echo "$(git hash-object "$f") $f"; done \
  > crates/gausswerk/plugins/measure.sources
