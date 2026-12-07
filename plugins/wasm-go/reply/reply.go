// Package reply makes what the menu item and the panel return:
// `result<list<action>, string>` in the WIT file.
package reply

import (
	"fmt"

	witTypes "go.bytecodealliance.org/pkg/wit/types"
	types "wit_component/gausswerk_plugin_types"
)

// Actions is what a menu item or a panel's update returns: actions for the
// app, or an error it shows in a notice.
type Actions = witTypes.Result[[]types.Action, string]

// Ok hands the app these actions.
func Ok(actions ...types.Action) Actions {
	return witTypes.Ok[[]types.Action, string](actions)
}

// Err is an error the app shows in a notice. Return one rather than panicking: a
// panic stops the plugin, and the app switches it off.
func Err(format string, args ...any) Actions {
	return witTypes.Err[[]types.Action](fmt.Sprintf(format, args...))
}
