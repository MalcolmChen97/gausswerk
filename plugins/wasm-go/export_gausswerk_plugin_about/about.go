// Package export_gausswerk_plugin_about is the plugin's `about` export: what
// it adds.
package export_gausswerk_plugin_about

import (
	registry "wit_component/gausswerk_plugin_registry"
	"wit_component/reply"
)

// Register adds Edit → Select Faint Splats (Go) and the Faint Splats (Go)
// panel, once, when the plugin loads.
func Register(app *registry.Registrar) reply.Result {
	// What the host lends a call (here the registrar) has to be given back
	// before the call returns, or the call fails ("borrow handles still
	// remain at the end of the call"). Rust's bindings do it when the handle
	// goes out of scope; Go has no destructors, so each export drops what
	// it's lent itself.
	defer app.Drop()
	item := app.AddMenuItem("faint", "Select Faint Splats (Go)", "edit")
	if item.IsErr() {
		return reply.Err("%s", item.Err())
	}
	// The handles the registrar returns change the item or panel later
	// (greying it out, a new label); this plugin keeps neither, so it drops
	// them once they're set up.
	menuItem := item.Ok()
	defer menuItem.Drop()
	menuItem.SetDescription("Selects splats less than 10% opaque.")

	added := app.AddPanel("faint", "Faint Splats (Go)")
	if added.IsErr() {
		return reply.Err("%s", added.Err())
	}
	panel := added.Ok()
	defer panel.Drop()
	return panel.SetIcon("sliders-horizontal")
}
