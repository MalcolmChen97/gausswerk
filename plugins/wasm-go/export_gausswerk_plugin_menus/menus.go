// Package export_gausswerk_plugin_menus is the plugin's `menus` export: Edit →
// Select Faint Splats (Go).
package export_gausswerk_plugin_menus

import (
	witTypes "go.bytecodealliance.org/pkg/wit/types"
	"wit_component/faint"
	host "wit_component/gausswerk_plugin_host"
	menus "wit_component/gausswerk_plugin_menus"
	"wit_component/reply"
)

// MenuItems lists the plugin's menu items; asked once, when it loads.
func MenuItems() []menus.MenuItem {
	return []menus.MenuItem{{
		Id:    "faint",
		Label: "Select Faint Splats (Go)",
		Menu:  menus.Menu_Edit,
		Hint:  witTypes.Some("Selects splats less than 10% opaque."),
	}}
}

// RunMenuItem runs the menu item id on the open document.
func RunMenuItem(id string, doc *host.Document) reply.Actions {
	// The document is lent for this call only, and the plugin has to give it
	// back before returning, or the call fails ("borrow handles still remain
	// at the end of the call"). Rust's bindings do it when theirs goes out
	// of scope; Go has no destructors, so each export that's lent it drops
	// it itself.
	defer doc.Drop()
	if id != "faint" {
		return reply.Err("no menu item %s", id)
	}
	return reply.Ok(faint.Select(doc, 0.1)...)
}
