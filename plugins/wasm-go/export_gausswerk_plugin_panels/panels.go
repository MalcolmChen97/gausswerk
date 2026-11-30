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
	panels "wit_component/gausswerk_plugin_panels"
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

// Panels lists the plugin's panels; asked once, when it loads.
func Panels() []panels.PanelInfo {
	return []panels.PanelInfo{{Id: "faint", Title: "Faint Splats (Go)", Category: panels.Category_Edit}}
}

// View is the panel's widgets now. It runs while the app draws a frame, so
// it only shows what Update worked out: counting a large cloud here could
// run over the short time limit view calls have.
func View(panel string, doc *host.Document) []panels.Widget {
	defer doc.Drop() // see RunMenuItem in export_gausswerk_plugin_menus
	label, current := "Not counted yet", false
	if counted != nil {
		label = fmt.Sprintf("%d splats", counted.splats)
		current = counted.revision == doc.Revision()
	}
	slider := panels.Slider{Value: threshold, Min: 0, Max: 1}
	return []panels.Widget{
		widget("threshold", "Opacity below", panels.MakeWidgetKindSlider(slider)),
		// Greyed out once the document has changed since the count.
		withEnabled(widget("count", label, panels.MakeWidgetKindText()), current),
		widget("row", "", panels.MakeWidgetKindRow()),
		widget("recount", "Count", panels.MakeWidgetKindButton()),
		widget("select", "Select", panels.MakeWidgetKindButton()),
		widget("end", "", panels.MakeWidgetKindEnd()),
	}
}

// Update handles what the user did to a widget.
func Update(panel string, event panels.Event, doc *host.Document) reply.Actions {
	defer doc.Drop()
	switch {
	case event.Id == "threshold" && event.Value.Tag() == panels.Value_Number:
		threshold = event.Value.Number()
		// Counted once the slider is let go, not on every step of a drag.
		if event.Done {
			recount(doc)
		}
		return reply.Ok()
	case event.Id == "recount":
		recount(doc)
		return reply.Ok()
	case event.Id == "select":
		return reply.Ok(faint.Select(doc, threshold)...)
	}
	return reply.Err("no widget %s", event.Id)
}

func recount(doc *host.Document) {
	counted = &count{revision: doc.Revision(), splats: len(faint.Splats(doc, threshold))}
}

// Overlay is what the panel draws in the scene: nothing.
func Overlay(panel string, doc *host.Document) []panels.Shape {
	defer doc.Drop()
	return nil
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

func widget(id, label string, kind panels.WidgetKind) panels.Widget {
	return panels.Widget{Id: id, Label: label, Hint: witTypes.None[string](), Enabled: true, Kind: kind}
}

func withEnabled(w panels.Widget, enabled bool) panels.Widget {
	w.Enabled = enabled
	return w
}
