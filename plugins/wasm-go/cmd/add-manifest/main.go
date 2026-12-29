// Command add-manifest puts a plugin's manifest (gausswerk.json) into its
// component as the custom section the app reads before running it,
// `gausswerk:manifest` (docs/plugins/sharing.md, "Manifest"). Rust plugins add it
// with an attribute; Go has none, so cmd/build runs this after building.
//
//	go run ./cmd/add-manifest plugin.wasm gausswerk.json
package main

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"os"
)

const section = "gausswerk:manifest"

func main() {
	if len(os.Args) != 3 {
		fmt.Fprintln(os.Stderr, "usage: add-manifest <component.wasm> <manifest.json>")
		os.Exit(2)
	}
	if err := add(os.Args[1], os.Args[2]); err != nil {
		fmt.Fprintln(os.Stderr, "add-manifest:", err)
		os.Exit(1)
	}
}

func add(component, manifest string) error {
	wasm, err := os.ReadFile(component)
	if err != nil {
		return err
	}
	if bytes.Contains(wasm, []byte(section)) {
		return fmt.Errorf("%s already has a %s section", component, section)
	}
	text, err := os.ReadFile(manifest)
	if err != nil {
		return err
	}
	// Compacted, after checking it's JSON at all; the app checks the rest.
	var compact bytes.Buffer
	if err := json.Compact(&compact, text); err != nil {
		return fmt.Errorf("%s: %w", manifest, err)
	}
	// A custom section: id 0, its size, then its name and contents. One at
	// the end of the component's own sections is where the app looks.
	name := binary.AppendUvarint(nil, uint64(len(section)))
	name = append(name, section...)
	body := append(name, compact.Bytes()...)
	out := append(wasm, 0)
	out = binary.AppendUvarint(out, uint64(len(body)))
	out = append(out, body...)
	return os.WriteFile(component, out, 0o644)
}
