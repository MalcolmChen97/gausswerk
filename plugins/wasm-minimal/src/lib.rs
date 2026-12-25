//! The smallest sandboxed Gausswerk plugin: one menu item (Edit -> Select
//! Faint Splats), built with wit-bindgen straight from the app's WIT file
//! rather than with the `gausswerk-plugin` crate. It uses only what the
//! `plugin` world has (`about` and `menus`; selections and the status
//! line), so the host's tests load it as a plugin without panels, tools,
//! formats or jobs, and its build for each release of the contract is kept
//! as a test fixture (`crates/gw-plugin-wasm/tests/fixtures/minimal-<version>.wasm`).
//!
//! Build it with `cargo build --release --target wasm32-wasip2` (in this
//! folder).

wit_bindgen::generate!({
    path: "../../crates/gw-plugin-wasm/wit",
    world: "plugin",
});

use exports::gausswerk::plugin::{about, menus};
use gausswerk::plugin::host::Document;
use gausswerk::plugin::registry::Registrar;
use gausswerk::plugin::types::{SelectionMode, SplatSet};
use gausswerk::plugin::{app_control, selecting};

struct Minimal;

impl about::Guest for Minimal {
    fn register(app: &Registrar) -> Result<(), String> {
        // The handle isn't kept: the item stays as registered.
        let item = app.add_menu_item("faint", "Select Faint Splats", "edit")?;
        item.set_description("Selects splats less than 10% opaque.");
        Ok(())
    }
}

impl menus::Guest for Minimal {
    fn run_menu_item(id: String, doc: &Document) -> Result<(), String> {
        if id != "faint" {
            return Err(format!("no menu item {id}"));
        }
        // Read in chunks, so a large cloud isn't copied at once.
        const CHUNK: u32 = 1 << 16;
        let n = doc.splat_count();
        let mut faint = Vec::new();
        for start in (0..n).step_by(CHUNK as usize) {
            let count = CHUNK.min(n - start);
            let opacities = doc.opacities(start, count);
            let selectable = doc.selectable(start, count);
            for (k, &o) in opacities.iter().enumerate() {
                // Stored before the sigmoid: below 10% is below ln(1/9).
                let below = o < (1.0f32 / 9.0).ln();
                if below && is_set(&selectable, k) {
                    faint.push(start + k as u32);
                }
            }
        }
        app_control::status(&format!("{} faint splats", faint.len()))?;
        selecting::select(
            &SplatSet::Indices(faint),
            SelectionMode::Set,
            "Select Faint Splats",
        )
    }
}

/// Whether splat `k` of a chunk is in `mask`, as `document.selectable` gives
/// one for the chunk: 32 splats a word, the first in its lowest bit.
fn is_set(mask: &[u32], k: usize) -> bool {
    let (word, bit) = (k / 32, k % 32);
    mask[word] & (1 << bit) != 0
}

export!(Minimal);

/// The plugin's manifest, which the app reads without running it: a static
/// with a section of its own becomes a custom section of the module, and
/// `used` keeps the linker from dropping it, as nothing reads it.
#[unsafe(link_section = "gausswerk:manifest")]
#[used]
static MANIFEST: [u8; include_bytes!("../gausswerk.json").len()] =
    *include_bytes!("../gausswerk.json");
