#!/usr/bin/env bash
# Builds the Go example into gw_wasm_go.wasm, with its manifest: copy that into
# a plugins folder (docs/plugins.md, "Sandboxed plugins"). Needs Go 1.27 or
# later and componentize-go 0.5 on the PATH (docs/plugins.md, "Plugins in
# other languages").
set -euo pipefail
cd "$(dirname "$0")"

# The app's contract, next to this example's world, which names it.
mkdir -p wit/deps
cp ../../crates/gw-plugin-wasm/wit/gausswerk.wit wit/deps/

# Without the builder's folders, which panic traces would name.
export GOFLAGS=-trimpath

# The bindings (wit_exports.go and the gausswerk_plugin_* packages), then the
# component, then its manifest.
componentize-go -d wit -w gausswerk:go-example/plugin bindings
componentize-go -d wit -w gausswerk:go-example/plugin build -o gw_wasm_go.wasm
go run ./cmd/add-manifest gw_wasm_go.wasm gausswerk.json
echo "built $(pwd)/gw_wasm_go.wasm"
