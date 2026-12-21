//! The app with its built-in plugins, on the desktop and the web.

// Release builds are GUI programs on Windows: no console window opens next to
// the app. Debug builds keep the console for log output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gausswerk::Gausswerk::default().run()
}
