// Package reply builds what the plugin's exports return: nothing, or an error
// the app shows.
package reply

import (
	"fmt"

	witTypes "go.bytecodealliance.org/pkg/wit/types"
)

// Result is what most exports and the app's functions return: nothing, or an
// error.
type Result = witTypes.Result[witTypes.Unit, string]

// Ok is success.
func Ok() Result {
	return witTypes.Ok[witTypes.Unit, string](witTypes.Unit{})
}

// Err is an error the app shows. Return one rather than panicking: a panic
// stops the plugin, and the app switches it off.
func Err(format string, args ...any) Result {
	return witTypes.Err[witTypes.Unit](fmt.Sprintf(format, args...))
}

// First is the first of results that failed, or Ok: for a run of calls to
// the app, each of which may fail.
func First(results ...Result) Result {
	for _, r := range results {
		if r.IsErr() {
			return r
		}
	}
	return Ok()
}
