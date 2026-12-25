//! The least a sandboxed Gausswerk plugin can be, to copy and start from:
//! a menu item (Edit → Select Faint Splats), a panel (Faint Splats, which
//! sets what's faint and selects it) and a tool (Click Select, which
//! selects the splat clicked). `plugins/wasm-example` shows everything
//! else, and `docs/plugins.md`, "Sandboxed plugins", explains it.
//!
//! Build it with `cargo build --release --target wasm32-wasip2` here, and
//! run the app on it from the repository root:
//!
//! ```sh
//! GAUSSWERK_PLUGIN_DIR=plugins/starter/target/wasm32-wasip2/release cargo run --features wasm-plugins
//! ```
//!
//! `cargo test` (for the computer it runs on, not wasm32) runs the tests
//! below: what doesn't call the app can be tested without it.

use std::sync::Mutex;

use gausswerk_plugin::prelude::*;
use gausswerk_plugin::tool_control::{ScreenShape, stroke};

/// Opacity, 0 to 1, below which a splat is faint: the panel's slider sets
/// it. A plugin's memory lives as long as the app runs it, so its state
/// is kept in statics. (A `Mutex` because statics must be safe to share
/// between threads, though a component has only one: it never waits.)
static FAINT: Mutex<f64> = Mutex::new(0.1);

struct Starter;

impl Plugin for Starter {
    fn register(app: &Registrar) -> Result<(), String> {
        let item = app.add_menu_item("faint", "Select Faint Splats", names::menu::EDIT)?;
        item.set_description("Selects the splats fainter than the Faint Splats panel says.");
        app.add_panel("faint", "Faint Splats")?;
        let tool = app.add_tool("click", "Click Select")?;
        tool.set_role(names::role::SELECT)?;
        tool.set_icon(names::icon::CURSOR_CLICK)?;
        tool.set_instructions("Click: select the splat under the pointer");
        Ok(())
    }

    fn run_menu_item(_id: String, doc: &Document) -> Result<(), String> {
        select_faint(doc)
    }

    fn view(_panel: String, ui: &Ui, _doc: &Document) -> Result<(), String> {
        let faint = *FAINT.lock().unwrap();
        ui.slider("faint", "Faint below", faint, 0.0, 1.0)
            .set_hint("Opacity below which a splat is faint.");
        ui.button("select", "Select Faint Splats");
        Ok(())
    }

    fn update(_panel: String, event: &Event, doc: &Document) -> Result<(), String> {
        match event.id().as_str() {
            "faint" => *FAINT.lock().unwrap() = event.number().ok_or("not a number")?,
            "select" => select_faint(doc)?,
            id => return Err(format!("no widget {id}")),
        }
        Ok(())
    }

    fn input(_tool: String, input: &InputEvent, _doc: &Document) -> Result<(), String> {
        if let (InputKind::Press, Some(at)) = (input.kind(), input.position()) {
            // The mode follows the keys held: Shift adds, Ctrl subtracts.
            let step = stroke(&ScreenShape::Click(at), input.mode())?;
            step.begin();
            step.finish();
        }
        Ok(())
    }
}

fn select_faint(doc: &Document) -> Result<(), String> {
    let below = *FAINT.lock().unwrap() as f32;
    let mut faint = Vec::new();
    // The document is read a chunk at a time.
    for (start, count) in chunks(doc.splat_count()) {
        let opacities = doc.opacities(start, count);
        let selectable = doc.selectable(start, count);
        for (k, (&o, s)) in opacities.iter().zip(bits(&selectable)).enumerate() {
            if s && is_faint(o, below) {
                faint.push(start + k as u32);
            }
        }
    }
    selecting::select(
        &SplatSet::Indices(faint),
        SelectionMode::Set,
        "Select Faint Splats",
    )
}

/// Whether a splat of `opacity` as stored (before the sigmoid, as in 3DGS
/// PLY files) is fainter than `below` (0 to 1).
fn is_faint(opacity: f32, below: f32) -> bool {
    1.0 / (1.0 + (-opacity).exp()) < below
}

gausswerk_plugin::export!(Starter);

// Who the plugin is. Its `id` (`author.plugin`) keeps its settings and
// data, so choose your own before anyone uses it, and never change it.
gausswerk_plugin::manifest!("gausswerk.json");

#[cfg(test)]
mod tests {
    use super::is_faint;

    #[test]
    fn opacity_is_compared_after_the_sigmoid() {
        // Stored 0 is 50% opaque.
        assert!(is_faint(0.0, 0.6));
        assert!(!is_faint(0.0, 0.4));
        assert!(is_faint(-5.0, 0.1));
    }
}
