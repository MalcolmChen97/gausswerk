//! Commands (`registrar.add-command`): something done to the scene with
//! parameters, which the app shows, checks and keeps the values of, and which
//! recipes run too. Each runs as a job, in an instance of its own.

use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::editing::{NewLayer, StateChange, add_layer, change_states};
use crate::gausswerk::plugin::splat_io::{CloudBuilder, Splats};
use crate::{Progress, thousands};

pub fn register(app: &Registrar) -> Result<(), String> {
    let scatter = app.add_command("scatter", "Scatter Splats")?;
    scatter.set_role(names::role::CREATE)?;
    scatter.set_icon(names::icon::SPARKLE)?;
    // After the app's own.
    scatter.set_order(1000)?;
    scatter.set_description("Adds round splats at random places in a ball.")?;
    scatter.set_details("Adds them as a new layer, leaving the others as they are.")?;
    scatter.set_help("Stand-ins to try a look or a tool on, in a scene that has none yet.")?;
    scatter.set_keywords(&["random".into(), "ball".into()])?;
    scatter.add_point("center", "Center", (0.0, 0.0, 0.0))?;
    let radius = scatter.add_number("radius", "Radius", 1.0, 0.01, 100.0)?;
    radius.set_logarithmic()?;
    radius.set_hint("How far from the center they are at most.")?;
    let count = scatter.add_count("count", "Splats", 1000, 1, 1_000_000)?;
    count.set_logarithmic()?;
    scatter.add_color("color", "Color", (1.0, 0.8, 0.2))?;
    let fill = scatter.add_choice(
        "fill",
        "Fill",
        &[
            ("ball".into(), "Ball".into()),
            ("shell".into(), "Shell".into()),
        ],
        "ball",
    )?;
    fill.set_option_hints(&["All through it.".into(), "Near its surface.".into()])?;
    let thickness = scatter.add_number("thickness", "Thickness", 10.0, 0.0, 100.0)?;
    thickness.set_unit("%")?;
    thickness.set_hint("The shell's, as a share of the radius.")?;
    thickness.set_when("fill", Some("shell"))?;
    let vary = scatter.add_switch("vary", "Vary Sizes", false)?;
    vary.set_advanced()?;
    let seed = scatter.add_count("seed", "Seed", 1, 0, 1000)?;
    seed.set_advanced()?;
    seed.set_hint("Another one puts them in other places.")?;

    // In a menu it runs with its parameters' defaults; a recipe can give
    // others.
    let thin = app.add_command("thin-out", "Thin Out")?;
    thin.set_menu(names::menu::EDIT, "thin")?;
    thin.set_description(
        "Deletes half of the selected splats at random, or of the active layer's with none \
         selected.",
    )?;
    thin.add_need(names::need::SPLATS)?;
    thin.add_shortcut("shift+t")?;
    thin.set_icon(names::icon::DOTS_THREE)?;
    thin.set_selection_bar("Thin", 1001)?;
    let share = thin.add_number("share", "Share", 50.0, 0.0, 100.0)?;
    share.set_unit("%")
}

pub fn run(
    command: &str,
    values: &CommandValues,
    doc: &Document,
    progress: &Progress,
) -> Result<(), String> {
    match command {
        "scatter" => scatter(values, progress),
        "thin-out" => thin_out(values, doc, progress),
        _ => Err(format!("no command {command}")),
    }
}

fn scatter(values: &CommandValues, progress: &Progress) -> Result<(), String> {
    let count = values.count("count")? as u32;
    let radius = values.number("radius")? as f32;
    let center = Vec3::from(values.point("center")?);
    let (r, g, b) = values.color("color")?;
    // The least distance from the center, as a share of the radius.
    let inner = match values.choice("fill")?.as_str() {
        "shell" => 1.0 - values.number("thickness")? as f32 / 100.0,
        _ => 0.0,
    };
    let vary = values.switch("vary")?;
    let mut random = Random(values.count("seed")?);
    // About touching, if they were spread evenly.
    let size = radius / (count as f32).cbrt();

    let cloud = CloudBuilder::new();
    for (start, n) in chunks(count) {
        let mut splats = Splats::default();
        for _ in 0..n {
            let at = center + radius * random.in_shell(inner);
            splats.positions.extend(at.to_array());
            let size = if vary {
                size * (0.5 + random.next())
            } else {
                size
            };
            splats.scales.extend([(0.5 * size).ln(); 3]);
            splats.rotations.extend([1.0, 0.0, 0.0, 0.0]);
            // Opaque: the sigmoid of 4 is 0.98.
            splats.opacities.push(4.0);
            // DC coefficients from colors, 0 to 1.
            splats
                .colors
                .extend([r, g, b].map(|c| (c - 0.5) / 0.282_095));
        }
        cloud.add(&splats)?;
        progress.report((start + n) as f32 / count as f32);
    }
    add_layer(&NewLayer::new("Scattered"), cloud, false, "Scatter Splats")?;
    app_control::status(&format!("{} splats scattered", thousands(count)))
}

fn thin_out(values: &CommandValues, doc: &Document, progress: &Progress) -> Result<(), String> {
    let share = values.number("share")? as f32 / 100.0;
    let all = doc.selected_count() == 0;
    // With something else active, nothing is in the layer.
    let active = doc.active_object();
    let layer = (active.kind == names::object::LAYER).then(|| active.at[0]);
    let total = doc.splat_count();
    let (mut seen, mut gone) = (0, Vec::new());
    let mut random = Random(1);
    for (start, count) in chunks(total) {
        // Of the layer's or the selected ones, those that can be deleted.
        let (mask, layers) = match all {
            true => (doc.selectable(start, count), doc.layer_of(start, count)),
            false => (doc.selected(start, count), Vec::new()),
        };
        for (k, on) in (0..count).zip(bits(&mask)) {
            if on && (!all || Some(layers[k as usize]) == layer) {
                seen += 1;
                if random.next() < share {
                    gone.push(start + k);
                }
            }
        }
        progress.report((start + count) as f32 / total as f32);
    }
    if gone.is_empty() {
        return Err("There's nothing to delete.".into());
    }
    let n = gone.len() as u32;
    change_states(&SplatSet::Indices(gone), StateChange::Delete, "Thin Out")?;
    app_control::status(&format!(
        "{} of {} splats deleted",
        thousands(n),
        thousands(seen)
    ))
}

/// Numbers that look random, the same ones for the same seed (SplitMix64).
struct Random(u64);

impl Random {
    /// From 0 to 1, without 1.
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        // The 24 bits an `f32` holds.
        ((z ^ (z >> 31)) >> 40) as f32 / (1u32 << 24) as f32
    }

    /// A point in the ball of radius 1, at least `inner` from its center.
    fn in_shell(&mut self, inner: f32) -> Vec3 {
        loop {
            let at = Vec3::from([0; 3].map(|_| 2.0 * self.next() - 1.0));
            let distance = at.length();
            if distance > 0.0 && distance <= 1.0 {
                // Pushed out of the hollow, in the same direction.
                return at / distance * (inner + (1.0 - inner) * distance);
            }
        }
    }
}
