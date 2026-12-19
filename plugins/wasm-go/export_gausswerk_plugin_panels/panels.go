// Package export_gausswerk_plugin_panels is the plugin's `panels` export: the
// Faint Splats (Go) panel, which counts and selects the splats below an
// opacity set with a slider, kept between sessions.
package export_gausswerk_plugin_panels

import (
	"encoding/json"
	"fmt"

	witTypes "go.bytecodealliance.org/pkg/wit/types"
	"wit_component/faint"
	host "wit_component/gausswerk_plugin_host"
	viewport "wit_component/gausswerk_plugin_viewport"
	widgets "wit_component/gausswerk_plugin_widgets"
	"wit_component/reply"
)

// The panel's state. A plugin's globals last as long as it's loaded: the
// app makes its calls one at a time, so they need no lock.
var (
	// What the slider is at, 0 to 1.
	threshold = 0.1
	// The last count and the document's revision it was made at, or nil
	// before the first.
	counted *count
)

type count struct {
	revision uint64
	splats   int
}

// View draws the panel's widgets on ui. It runs while the app draws a frame,
// so it only shows what Update worked out: counting a large cloud here could
// run over the short time limit view calls have.
func View(panel string, ui *widgets.Ui, doc *host.Document) reply.Result {
	defer ui.Drop() // see Register in export_gausswerk_plugin_about
	defer doc.Drop()
	label, current := "Not counted yet", false
	if counted != nil {
		label = fmt.Sprintf("%d splats", counted.splats)
		current = counted.revision == doc.Revision()
	}
	// Each widget call returns a handle that changes the widget's other
	// settings during this call; Go drops it by hand, like what's lent.
	slider := ui.Slider("threshold", "Opacity below", threshold, 0, 1)
	defer slider.Drop()
	if r := slider.SetDecimals(2); r.IsErr() {
		return r
	}
	text := ui.Text(label)
	defer text.Drop()
	// Greyed out once the document has changed since the count.
	text.SetEnabled(current)
	ui.BeginRow()
	ui.Button("recount", "Count").Drop()
	ui.Button("select", "Select").Drop()
	ui.End()
	return reply.Ok()
}

// Update handles what the user did to a widget.
func Update(panel string, event *widgets.Event, doc *host.Document) reply.Result {
	defer event.Drop()
	defer doc.Drop()
	switch id := event.Id(); {
	case id == "threshold" && event.Number().IsSome():
		threshold = event.Number().Some()
		// Counted once the slider is let go, not on every step of a drag.
		if event.Done() {
			recount(doc)
		}
		return reply.Ok()
	case id == "recount":
		recount(doc)
		return reply.Ok()
	case id == "select":
		return faint.Select(doc, threshold)
	default:
		return reply.Err("no widget %s", id)
	}
}

func recount(doc *host.Document) {
	counted = &count{revision: doc.Revision(), splats: len(faint.Splats(doc, threshold))}
}

// Overlay is what the panel draws in the viewport: nothing.
func Overlay(panel string, camera *viewport.Camera, painter *viewport.Painter, doc *host.Document) reply.Result {
	camera.Drop()
	painter.Drop()
	doc.Drop()
	return reply.Ok()
}

// The settings kept between sessions, as JSON.
type settings struct {
	Threshold float64 `json:"threshold"`
}

// SaveSettings is asked when the app quits.
func SaveSettings(panel string) witTypes.Option[string] {
	saved, err := json.Marshal(settings{threshold})
	if err != nil {
		return witTypes.None[string]()
	}
	return witTypes.Some(string(saved))
}

// LoadSettings hands back what SaveSettings returned in an earlier session,
// perhaps by an older version of the plugin: what doesn't parse is left as
// it is.
func LoadSettings(panel string, saved string) {
	var s settings
	if err := json.Unmarshal([]byte(saved), &s); err != nil || s.Threshold <= 0 || s.Threshold >= 1 {
		host.Log("settings not used: " + saved)
		return
	}
	threshold = s.Threshold
}
