// Package faint finds the splats below an opacity, for the menu item and the
// panel.
package faint

import (
	"fmt"
	"math"

	app "wit_component/gausswerk_plugin_app_control"
	host "wit_component/gausswerk_plugin_host"
	selecting "wit_component/gausswerk_plugin_selecting"
	types "wit_component/gausswerk_plugin_types"
	"wit_component/reply"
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
			if opacity < limit && isSet(selectable, k) {
				found = append(found, start+uint32(k))
			}
		}
	}
	return found
}

// isSet returns whether splat k of a chunk is in mask, as Document.Selectable
// gives one for the chunk: 32 splats a word, the first in its lowest bit.
func isSet(mask []uint32, k int) bool {
	word, bit := k/32, k%32
	return mask[word]&(1<<bit) != 0
}

// Select selects the splats less opaque than threshold, saying how many. The
// app makes the selection, an undo step, once the call returns.
func Select(doc *host.Document, threshold float64) reply.Result {
	found := Splats(doc, threshold)
	return reply.First(
		app.Status(fmt.Sprintf("%d faint splats", len(found))),
		selecting.Select(types.MakeSplatSetIndices(found), types.SelectionMode_Set, "Select Faint Splats"),
	)
}
