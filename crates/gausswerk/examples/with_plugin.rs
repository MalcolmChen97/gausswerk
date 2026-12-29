//! The app with a plugin from outside it: what the `main.rs` of a plugin's own
//! repository looks like (docs/plugins/compiled-in.md, "In a repository of your own"),
//! here with the example plugin.
//!
//! cargo run -p gausswerk --example with_plugin

// No console window beside a release build on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gausswerk::Gausswerk::default()
        .plugin(gw_plugin_example::plugin())
        .run()
}
