// aux-build:gw_plugin_api.rs
// aux-build:gw_plugin_paint.rs
// rustc-env:GAUSSWERK_LINTS_FOLDER=/crates/gausswerk

//! The app, naming what plugins are written on and a built-in plugin.

extern crate gw_plugin_api;
extern crate gw_plugin_paint;

use gw_plugin_api::Registry;
use gw_plugin_paint::Paint;

fn names_by_path(_: &Registry) {
    gw_plugin_paint::plugin();
}

fn names_what_it_reexports(_: gw_plugin_paint::Reexported) {}

#[expect(app_names_plugin_crate, reason = "a test of exceptions")]
fn says_why() {
    gw_plugin_paint::plugin();
}

fn main() {}
