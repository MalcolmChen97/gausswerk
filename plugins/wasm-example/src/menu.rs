//! The menu items that aren't elsewhere: a selection worked out in the
//! plugin (Select Faint Splats), one the GPU makes with a filter the plugin
//! writes (Select Brighter than Average), a job whose result is GPU work
//! (Select Brightest 10%) and colors drawn by a shader (Color by Opacity).
//! The list of every menu item, and which module runs each, is here too.

use std::sync::atomic::{AtomicBool, Ordering};

use gausswerk_plugin::job_control::{JobOptions, Progress, start_job};
use gausswerk_plugin::prelude::*;

use crate::{BRIGHTER, BY_OPACITY, PLAIN, SH_C0, chunks, edits, misbehave, scene};

/// Splats fainter than this are "faint".
const FAINT: f32 = 0.1;

/// Whether the splats are drawn by opacity. A plugin's memory lives as long
/// as the app runs it, so state can be kept between calls.
static BY_OPACITY_ON: AtomicBool = AtomicBool::new(false);

/// The menu items on the tools rail too: deleting faint splats is a step
/// of cleaning up.
pub fn roles() -> Vec<MenuItemRole> {
    vec![MenuItemRole::new("delete-faint", Role::CleanUp).icon("broom")]
}

/// Every menu item, those for the host's tests with the `misbehave`
/// feature.
pub fn items() -> Vec<MenuItem> {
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
            "brightest",
            "Select Brightest 10%",
            Menu::Edit,
            "Selects the brightest tenth of the splats (in the background, then on the GPU)",
        ),
        item(
            "by-opacity",
            "Color by Opacity",
            Menu::View,
            "Draws faint splats blue and opaque ones red, or as they are again.",
        ),
        item(
            "delete-faint",
            "Delete Faint Splats",
            Menu::Edit,
            "Deletes splats less than 10% opaque.",
        ),
        item(
            "grey",
            "Grey Out Selection",
            Menu::Splats,
            "Makes the selected splats mid grey from every side.",
        ),
        item(
            "axes",
            "Add Axis Splats",
            Menu::Splats,
            "Adds a layer of red, green and blue splats along the axes.",
        ),
        item(
            "soften",
            "Soften View-Dependent Color",
            Menu::Splats,
            "Halves how much the selected splats' color changes with the view.",
        ),
        item(
            "hide-others",
            "Hide Other Layers",
            Menu::View,
            "Hides every layer but the active one, for Show Hidden Layers to show again.",
        ),
        item(
            "show-hidden",
            "Show Hidden Layers",
            Menu::View,
            "Shows the layers Hide Other Layers hid, and frames the scene.",
        ),
        item(
            "golden",
            "Golden Hour",
            Menu::View,
            "Lights the scene with a low, warm sun that casts shadows.",
        ),
        item(
            "meters",
            "Scale to Meters",
            Menu::View,
            "Scales the scene so that its units are meters, once a known length has been measured.",
        ),
        item(
            "describe",
            "Describe the Scene",
            Menu::View,
            "Says in a passing message what layers there are and how many splats are \
             hidden, locked or deleted.",
        ),
    ];
    if cfg!(feature = "misbehave") {
        items.extend([
            item("loop", "Loop Forever", Menu::Edit, "Never returns"),
            item("panic", "Panic", Menu::Edit, "Crashes"),
            item("hog", "Grab Memory", Menu::Edit, "Asks for 1.5 GB."),
            item(
                "endless",
                "Endless Job",
                Menu::Edit,
                "A job that never ends.",
            ),
            item(
                "gpu",
                "GPU Job",
                Menu::Edit,
                "A job that deletes splat 3, then colors by opacity and selects on the GPU.",
            ),
            item(
                "bad-edit",
                "Bad Edit",
                Menu::Edit,
                "An edit that can't be made.",
            ),
            item(
                "delete-select",
                "Delete and Select",
                Menu::Edit,
                "Deletes splats 3 and 4, then selects 3 to 5.",
            ),
            item(
                "layer-edits",
                "Edit Layers",
                Menu::Edit,
                "Renames, moves, relights, copies and reduces layer 0, and doubles the scene.",
            ),
            item(
                "step-edits",
                "Edits in Steps",
                Menu::Edit,
                "Hides and locks a splat as one step, and deletes one in a step it cancels.",
            ),
            item(
                "light-measure",
                "Light and Measure",
                Menu::Edit,
                "Keeps two measurements, changes and removes them, and brightens by a stop.",
            ),
            item(
                "merge-two",
                "Merge Two",
                Menu::Edit,
                "Merges splats 1 and 2 into one.",
            ),
            item(
                "count-brighter",
                "Count Brighter than Grey",
                Menu::Edit,
                "Counts the splats brighter than grey on the GPU, and says how many.",
            ),
            item(
                "paint-bend",
                "Paint and Bend",
                Menu::Edit,
                "Selects everything, paints splats 1 and 2, lifts the selection and locks splat 1.",
            ),
            item(
                "soften-here",
                "Soften Here",
                Menu::Splats,
                "Soften View-Dependent Color, not in a job.",
            ),
            item(
                "ask-app",
                "Ask the App",
                Menu::View,
                "Asks for a layer, a tool, a camera move, a transform and a notice.",
            ),
            item(
                "heard",
                "Events Heard",
                Menu::View,
                "Says what the plugin heard happen.",
            ),
            item(
                "describe-job",
                "Describe the Scene in a Job",
                Menu::View,
                "Describe the Scene, from a job's copy of the document.",
            ),
            item(
                "soften-without",
                "Soften Without SH",
                Menu::Splats,
                "Soften View-Dependent Color in a job that didn't ask for the higher SH.",
            ),
        ]);
    }
    items
}

/// Runs menu item `id`.
pub fn run(id: String, doc: &Document) -> Result<Vec<Action>, String> {
    match id.as_str() {
        "faint" => Ok(select_faint(doc)),
        "delete-faint" => edits::delete_faint(doc),
        "grey" => edits::grey_out(doc),
        "axes" => edits::add_axes(),
        "describe" => Ok(scene::describe(doc)),
        "golden" => scene::golden_hour(),
        "meters" => scene::scale_to_meters(doc),
        "hide-others" => scene::hide_others(doc),
        "show-hidden" => scene::show_hidden(doc),
        "ask-app" if cfg!(feature = "misbehave") => scene::ask_app(),
        "heard" if cfg!(feature = "misbehave") => Ok(scene::heard()),
        "describe-job" if cfg!(feature = "misbehave") => {
            start_job("Describe the Scene", "describe", &[], PLAIN)?;
            Ok(Vec::new())
        }
        // A job, for large selections: it has to ask for the higher SH
        // to read them. What it can't do is said now, not when it ends.
        "soften" => {
            if doc.sh_rest_count() == 0 {
                return Err("the splats have no view-dependent color".into());
            }
            if doc.selected_count() == 0 {
                return Err("nothing selected".into());
            }
            let options = JobOptions { sh_rest: true };
            start_job("Soften View-Dependent Color", "soften", &[], options)?;
            Ok(Vec::new())
        }
        "soften-here" if cfg!(feature = "misbehave") => edits::soften(doc),
        "soften-without" if cfg!(feature = "misbehave") => {
            start_job("Soften View-Dependent Color", "soften", &[], PLAIN)?;
            Ok(Vec::new())
        }
        "bad-edit" if cfg!(feature = "misbehave") => edits::bad_edit(),
        "delete-select" if cfg!(feature = "misbehave") => edits::delete_then_select(),
        "layer-edits" if cfg!(feature = "misbehave") => edits::layer_edits(),
        "merge-two" if cfg!(feature = "misbehave") => edits::merge_two(doc),
        "light-measure" if cfg!(feature = "misbehave") => scene::light_and_measure(doc),
        "step-edits" if cfg!(feature = "misbehave") => edits::step_edits(),
        "count-brighter" if cfg!(feature = "misbehave") => misbehave::count_brighter(),
        "paint-bend" if cfg!(feature = "misbehave") => edits::paint_and_bend(doc),
        "brighter" => select_brighter(doc),
        // A job, for large clouds, that ends in GPU work.
        "brightest" => {
            start_job("Select Brightest 10%", "brightest", &[], PLAIN)?;
            Ok(Vec::new())
        }
        "by-opacity" => Ok(toggle_colors()),
        "loop" if cfg!(feature = "misbehave") => loop {
            std::hint::black_box(());
        },
        "panic" if cfg!(feature = "misbehave") => panic!("on purpose"),
        "hog" if cfg!(feature = "misbehave") => {
            let hog = vec![1u8; 3 << 29];
            Ok(vec![Action::Status(format!("{}", hog.len()))])
        }
        "endless" | "gpu" if cfg!(feature = "misbehave") => {
            start_job(&id, &id, &[], PLAIN)?;
            Ok(Vec::new())
        }
        _ => Err(format!("no menu item {id}")),
    }
}

/// The selectable splats less opaque than `FAINT`.
pub(crate) fn faint(doc: &Document) -> Vec<u32> {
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
    faint
}

fn select_faint(doc: &Document) -> Vec<Action> {
    let faint = faint(doc);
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
        for luma in brightness(doc, start, count) {
            sum += luma as f64;
            n += 1;
        }
    }
    if n == 0 {
        return Err("no splats to compare".into());
    }
    let average = (sum / n as f64) as f32;
    Ok(vec![select_above(average, "Select Brighter than Average")])
}

/// The brightness of the selectable splats among `count` from `start`, as
/// `BRIGHTER` works it out.
fn brightness(doc: &Document, start: u32, count: u32) -> Vec<f32> {
    let colors = doc.colors(start, count);
    let selectable = doc.selectable(start, count);
    let colors = colors.as_chunks::<3>().0.iter().zip(&selectable);
    colors
        .filter(|(_, s)| **s)
        .map(|(dc, _)| {
            let rgb = dc.iter().map(|&c| (0.5 + SH_C0 * c).clamp(0.0, 1.0));
            rgb.zip([0.2126, 0.7152, 0.0722]).map(|(c, w)| c * w).sum()
        })
        .collect()
}

/// A selection, on the GPU, of the splats brighter than `threshold`.
pub(crate) fn select_above(threshold: f32, label: &str) -> Action {
    let shader = Shader {
        source: BRIGHTER.into(),
        params: vec![(threshold, 0.0, 0.0, 0.0)],
    };
    Action::SelectByFilter((shader, SelectionMode::Set, label.into()))
}

/// The Select Brightest 10% job: finding how bright the brightest tenth
/// is takes every splat's brightness, held and partly sorted, too slow
/// for a menu item's call on a large cloud. The job hands back only that
/// threshold, in a GPU filter that the app runs once the job is done.
pub(crate) fn select_brightest(doc: &Document, progress: &Progress) -> Result<Vec<Action>, String> {
    let n = doc.splat_count();
    let mut lumas = Vec::with_capacity(n as usize);
    for (start, count) in chunks(n) {
        lumas.extend(brightness(doc, start, count));
        progress.report(0.8 * (start + count) as f32 / n as f32);
    }
    if lumas.is_empty() {
        return Err("no splats to compare".into());
    }
    let below = lumas.len() - lumas.len().div_ceil(10);
    // The dimmest splat kept, with the dimmer ones before it.
    let (dimmer, &mut dimmest, _) = lumas.select_nth_unstable_by(below, f32::total_cmp);
    // Halfway between it and the brightest left out, so that the GPU's
    // rounding (it holds colors as half floats) doesn't move splats across.
    let left_out = dimmer.iter().copied().fold(-1.0, f32::max);
    let threshold = (left_out + dimmest) / 2.0;
    progress.report(1.0);
    Ok(vec![
        Action::Status(format!("Brighter than {threshold:.3}")),
        select_above(threshold, "Select Brightest 10%"),
    ])
}

fn toggle_colors() -> Vec<Action> {
    let on = !BY_OPACITY_ON.fetch_xor(true, Ordering::Relaxed);
    let shader = on.then(|| Shader {
        source: BY_OPACITY.into(),
        params: Vec::new(),
    });
    vec![Action::SetSplatColors(shader)]
}
