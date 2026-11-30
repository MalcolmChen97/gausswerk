// Package faint finds the splats below an opacity, for the menu item and the
// panel.
package faint

import (
	"fmt"
	"math"

	witTypes "go.bytecodealliance.org/pkg/wit/types"
	host "wit_component/gausswerk_plugin_host"
	types "wit_component/gausswerk_plugin_types"
)

// Splats are read a chunk at a time, so a large cloud isn't copied at once.
const chunk = 1 << 16

// Splats returns the splats less opaque than threshold (0 to 1) that can be
// selected.
func Splats(doc *host.Document, threshold float64) []uint32 {
	// Opacities are stored before the sigmoid: below threshold is below its
	// logit.
	limit := float32(math.Log(threshold / (1 - threshold)))
	n := doc.SplatCount()
	var found []uint32
	for start := uint32(0); start < n; start += chunk {
		count := min(chunk, n-start)
		opacities := doc.Opacities(start, count)
		selectable := doc.Selectable(start, count)
		for k, opacity := range opacities {
			if selectable[k] && opacity < limit {
				found = append(found, start+uint32(k))
			}
		}
	}
	return found
}

// Select selects the splats less opaque than threshold, saying how many.
func Select(doc *host.Document, threshold float64) []types.Action {
	found := Splats(doc, threshold)
	selection := witTypes.Tuple3[[]uint32, types.SelectionMode, string]{
		F0: found,
		F1: types.SelectionMode_Set,
		F2: "Select Faint Splats",
	}
	return []types.Action{
		types.MakeActionStatus(fmt.Sprintf("%d faint splats", len(found))),
		types.MakeActionSelect(selection),
	}
}
