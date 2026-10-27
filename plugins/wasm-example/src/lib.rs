//! A sandboxed Gausswerk plugin: a WebAssembly component built from the
//! app's WIT file, loaded at run time from the plugins folder. It can only
//! read the document it's lent and return actions for the app to do.
//!
//! Build it with
//! `cargo build --release --target wasm32-wasip2` (in this folder), and
//! copy `target/wasm32-wasip2/release/gw_wasm_example.wasm` into a plugins
//! folder (see `docs/plugins.md`, "Sandboxed plugins").

use std::sync::atomic::{AtomicBool, Ordering};

// Generates the Rust side of the WIT world: the imported `host` functions
// and `document` resource, the shared types, and a `Guest` trait for the
// exports, which `export!` below wires up to `Example`.
wit_bindgen::generate!({
    path: "../../crates/gw-plugin-wasm/wit",
    world: "plugin",
});

// `Action`, `Document` and `MenuItem` are in scope already: the world
// `use`s them.
use gausswerk::plugin::host::log;
use gausswerk::plugin::types::{Menu, SelectionMode, Shader};

/// Splats read from the host per call: large enough that calls are few,
/// small enough that a chunk is a few hundred kB.
const CHUNK: u32 = 1 << 16;

/// The 0th spherical harmonic: base color = 0.5 + C0 · DC.
const SH_C0: f32 = 0.282_094_8;

/// Splats fainter than this are "faint".
const FAINT: f32 = 0.1;

const BRIGHTER: &str = "
fn keep(i: u32) -> bool {
    let c = splat_color(i);
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)) > param(0u).x;
}
";

const BY_OPACITY: &str = "
fn color(i: u32) -> vec4<f32> {
    let a = splat_opacity(i);
    return vec4<f32>(a, 0.25, 1.0 - a, 1.0);
}
";

/// Whether the splats are drawn by opacity. A plugin's memory lives as long
/// as the app runs it, so state can be kept between calls.
static BY_OPACITY_ON: AtomicBool = AtomicBool::new(false);

struct Example;

impl Guest for Example {
    fn name() -> String {
        "WebAssembly Example".into()
    }

    fn menu_items() -> Vec<MenuItem> {
        let item = |id: &str, label: &str, menu, hint: &str| MenuItem {
            id: id.into(),
            label: label.into(),
            menu,
            hint: Some(hint.into()),
        };
        let mut items = vec![
            item(
                "faint",
                "Select Faint Splats",
                Menu::Edit,
                "Selects splats less than 10% opaque (worked out in the plugin)",
            ),
            item(
                "brighter",
                "Select Brighter than Average",
                Menu::Edit,
                "Selects splats brighter than the average (on the GPU)",
            ),
            item(
                "by-opacity",
                "Color by Opacity",
                Menu::View,
                "Draws faint splats blue and opaque ones red, or as they are again",
            ),
        ];
        if cfg!(feature = "misbehave") {
            items.extend([
                item("loop", "Loop Forever", Menu::Edit, "Never returns"),
                item("panic", "Panic", Menu::Edit, "Crashes"),
                item("hog", "Grab Memory", Menu::Edit, "Asks for 1.5 GB"),
            ]);
        }
        items
    }

    fn run_menu_item(id: String, doc: &Document) -> Result<Vec<Action>, String> {
        match id.as_str() {
            "faint" => Ok(select_faint(doc)),
            "brighter" => select_brighter(doc),
            "by-opacity" => Ok(toggle_colors()),
            "loop" if cfg!(feature = "misbehave") => loop {
                std::hint::black_box(());
            },
            "panic" if cfg!(feature = "misbehave") => panic!("on purpose"),
            "hog" if cfg!(feature = "misbehave") => {
                let hog = vec![1u8; 3 << 29];
                Ok(vec![Action::Status(format!("{}", hog.len()))])
            }
            _ => Err(format!("no menu item {id}")),
        }
    }
}

/// Splats `0..n` in chunks: `(start, count)`.
fn chunks(n: u32) -> impl Iterator<Item = (u32, u32)> {
    (0..n)
        .step_by(CHUNK as usize)
        .map(move |s| (s, CHUNK.min(n - s)))
}

fn select_faint(doc: &Document) -> Vec<Action> {
    let mut faint = Vec::new();
    for (start, count) in chunks(doc.splat_count()) {
        let opacities = doc.opacities(start, count);
        let selectable = doc.selectable(start, count);
        for (k, (&o, &s)) in opacities.iter().zip(&selectable).enumerate() {
            // Stored before the sigmoid.
            if s && 1.0 / (1.0 + (-o).exp()) < FAINT {
                faint.push(start + k as u32);
            }
        }
    }
    log(&format!("{} faint splats", faint.len()));
    vec![
        Action::Status(format!("{} faint splats", faint.len())),
        Action::Select((faint, SelectionMode::Set, "Select Faint Splats".into())),
    ]
}

/// Works out the average brightness here, then lets the GPU compare each
/// splat with it.
fn select_brighter(doc: &Document) -> Result<Vec<Action>, String> {
    let (mut sum, mut n) = (0.0f64, 0u32);
    for (start, count) in chunks(doc.splat_count()) {
        let colors = doc.colors(start, count);
        let selectable = doc.selectable(start, count);
        for (dc, _) in colors
            .as_chunks::<3>()
            .0
            .iter()
            .zip(&selectable)
            .filter(|(_, s)| **s)
        {
            let rgb = dc.iter().map(|&c| (0.5 + SH_C0 * c).clamp(0.0, 1.0));
            let luma: f32 = rgb.zip([0.2126, 0.7152, 0.0722]).map(|(c, w)| c * w).sum();
            sum += luma as f64;
            n += 1;
        }
    }
    if n == 0 {
        return Err("no splats to compare".into());
    }
    let average = (sum / n as f64) as f32;
    let shader = Shader {
        source: BRIGHTER.into(),
        params: vec![(average, 0.0, 0.0, 0.0)],
    };
    Ok(vec![Action::SelectByFilter((
        shader,
        SelectionMode::Set,
        "Select Brighter than Average".into(),
    ))])
}

fn toggle_colors() -> Vec<Action> {
    let on = !BY_OPACITY_ON.fetch_xor(true, Ordering::Relaxed);
    let shader = on.then(|| Shader {
        source: BY_OPACITY.into(),
        params: Vec::new(),
    });
    vec![Action::SetSplatColors(shader)]
}

export!(Example);
