// Package export_gausswerk_plugin_menus is the plugin's `menus` export: Edit →
// Select Faint Splats (Go).
package export_gausswerk_plugin_menus

import (
	"wit_component/faint"
	host "wit_component/gausswerk_plugin_host"
	"wit_component/reply"
)

// RunMenuItem runs the menu item id on the open document.
func RunMenuItem(id string, doc *host.Document) reply.Result {
	defer doc.Drop() // see Register in export_gausswerk_plugin_about
	if id != "faint" {
		return reply.Err("no menu item %s", id)
	}
	return faint.Select(doc, 0.1)
}
