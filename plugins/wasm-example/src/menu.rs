//! The menu items that aren't elsewhere: a selection worked out in the
//! plugin (Select Faint Splats), one the GPU makes with a filter the plugin
//! writes (Select Brighter than Average), a job whose result is GPU work
//! (Select Brightest 10%), colors drawn by a shader (Color by Opacity,
//! checked while it's on) and the view's own settings, toggled by a key and
//! while a job runs too (Show Splat Reach). The list of every menu item, and
//! which module runs each, is here too, with the handles kept to change two of
//! them later: Color by Opacity's check, and Show Hidden Layers, greyed out
//! while there's nothing for it to show. Grey Out Selection is greyed out
//! while nothing is selected, which the app checks without asking, and has a
//! button in the selection bar. The three selections are in a submenu of the
//! plugin's own (Edit → Select by Look).

use std::sync::Mutex;

use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::job_control::{Progress, start_job};
use gausswerk_plugin::prelude::*;

use crate::{
    BRIGHTER, BY_OPACITY, SH_C0, chunks, clipboard, edits, faces, looking, mesh_layers, misbehave,
    point_files, scene, seen_points, tidy,
};

/// Splats fainter than this are "faint".
const FAINT: f32 = 0.1;

/// Color by Opacity's handle: checked while the splats are drawn by
/// opacity. A plugin's memory lives as long as the app runs it, so
/// handles and state can be kept between calls.
static BY_OPACITY_ITEM: Mutex<Option<MenuItem>> = Mutex::new(None);

/// Whether the splats are drawn by opacity.
static BY_OPACITY_ON: Mutex<bool> = Mutex::new(false);

/// Show Hidden Layers' handle: greyed out until Hide Other Layers has
/// hidden something (`can_show_hidden`).
static SHOW_HIDDEN_ITEM: Mutex<Option<MenuItem>> = Mutex::new(None);

/// The item that's given another name once it's run, for the host's tests.
static RELABEL_ITEM: Mutex<Option<MenuItem>> = Mutex::new(None);

/// Why Show Hidden Layers is greyed out.
const NOTHING_HIDDEN: &str = "Hide other layers first.";

/// The plugin's own submenu of Edit, for the selections by how splats look: its
/// id, and the path that names it as an item's menu.
const BY_LOOK: &str = "by-look";
const EDIT_BY_LOOK: &str = "edit/by-look";

/// Every menu item: id, label, menu and tooltip.
const ITEMS: [(&str, &str, &str, &str); 32] = [
    (
        "faint",
        "Select Faint Splats",
        EDIT_BY_LOOK,
        "Selects splats less than 10% opaque (worked out in the plugin).",
    ),
    (
        "brighter",
        "Select Brighter than Average",
        EDIT_BY_LOOK,
        "Selects splats brighter than the average (on the GPU).",
    ),
    (
        "brightest",
        "Select Brightest 10%",
        EDIT_BY_LOOK,
        "Selects the brightest tenth of the splats (in the background, then on the GPU).",
    ),
    (
        "faint-out",
        "Keep Faint Splats Out",
        EDIT_BY_LOOK,
        "While checked, takes splats less than 10% opaque out of every selection made.",
    ),
    (
        "by-opacity",
        "Color by Opacity",
        names::menu::VIEW,
        "Draws faint splats blue and opaque ones red, or as they are again.",
    ),
    (
        "reach",
        "Show Splat Reach",
        names::menu::VIEW,
        "Draws a ring at the edge of every splat, and no grid behind them.",
    ),
    (
        "turn",
        "Turn a Quarter",
        names::menu::EDIT,
        "Turns the selection, or the active layer, 90° around the scene's up.",
    ),
    (
        "level-axes",
        "Level the Axes",
        names::menu::EDIT,
        "Stands the selection's local axes upright, or goes back to its own.",
    ),
    (
        "measure-camera",
        "Measure from the Camera",
        names::menu::VIEW,
        "Keeps a measurement from the camera to the point it looks at.",
    ),
    (
        "describe-view",
        "Describe What's in View",
        names::menu::VIEW,
        "Says what transforms act on, how far the camera is and the splats' average color.",
    ),
    (
        "filter",
        "Filter by Opacity…",
        names::menu::EDIT,
        "Opens the Opacity Filter, which selects splats by how opaque they are.",
    ),
    (
        "copy-points",
        "Copy as Points",
        names::menu::EDIT,
        "Copies the selected splats as text, a line of position and color each.",
    ),
    (
        "paste-points",
        "Paste Points",
        names::menu::EDIT,
        "Adds a layer of the points pasted, a line of position and color each.",
    ),
    (
        "add-point-files",
        "Add Point Files…",
        names::menu::EDIT,
        "Adds a layer of the points in the lists you pick (.xyz).",
    ),
    (
        "add-point-folder",
        "Add Folder of Points…",
        names::menu::EDIT,
        "Adds a layer of the points in every list (.xyz) in a folder, and in the folders under it.",
    ),
    (
        "save-points",
        "Save Selection as Points…",
        names::menu::EDIT,
        "Saves the selected splats as a list, a line of position and color each.",
    ),
    (
        "seen-points",
        "Add Points Seen from Here",
        names::menu::EDIT,
        "Adds a layer of points on what the camera sees of the selected splats, or of the active layer.",
    ),
    (
        "delete-faint",
        "Delete Faint Splats",
        names::menu::EDIT,
        "Deletes splats less than 10% opaque.",
    ),
    (
        "grey",
        "Grey Out Selection",
        names::menu::EDIT,
        "Makes the selected splats mid grey from every side.",
    ),
    (
        "axes",
        "Add Axis Splats",
        names::menu::EDIT,
        "Adds a layer of red, green and blue splats along the axes.",
    ),
    (
        "beads",
        "Add Beads",
        names::menu::EDIT,
        "Adds a layer of balls over the selection, in its colors.",
    ),
    (
        "pyramid",
        "Add Pyramid",
        names::menu::EDIT,
        "Adds a layer with a pyramid where the camera looks, its faces selected.",
    ),
    (
        "hide-small",
        "Hide Small Parts",
        names::menu::EDIT,
        "Hides the active mesh layer's parts under a twentieth of its size.",
    ),
    (
        "spread",
        "Spread Parts",
        names::menu::EDIT,
        "Moves the active mesh layer's parts away from its center.",
    ),
    (
        "upward",
        "Select Upward Faces",
        names::menu::EDIT,
        "Selects the active mesh layer's faces within 30° of facing up.",
    ),
    (
        "paint-faces",
        "Paint Selected Faces",
        names::menu::EDIT,
        "Paints the active mesh layer's selected faces orange.",
    ),
    (
        "soften",
        "Soften View-Dependent Color",
        names::menu::EDIT,
        "Halves how much the selected splats' color changes with the view.",
    ),
    (
        "hide-others",
        "Hide Other Layers",
        names::menu::VIEW,
        "Hides every layer but the active one, for Show Hidden Layers to show again.",
    ),
    (
        "show-hidden",
        "Show Hidden Layers",
        names::menu::VIEW,
        "Shows the layers Hide Other Layers hid, and frames the scene.",
    ),
    (
        "golden",
        "Golden Hour",
        names::menu::VIEW,
        "Lights the scene with a low, warm sun that casts shadows.",
    ),
    (
        "meters",
        "Scale to Meters",
        names::menu::VIEW,
        "Scales the scene so that its units are meters, once a known length has been measured.",
    ),
    (
        "describe",
        "Describe the Scene",
        names::menu::VIEW,
        "Says in a passing message what layers there are and how many splats are hidden, locked or deleted.",
    ),
];

/// The menu items for the host's tests, with the `misbehave` feature.
const MISBEHAVING: [(&str, &str, &str, &str); 30] = [
    ("loop", "Loop Forever", "edit", "Never returns."),
    ("panic", "Panic", "edit", "Crashes."),
    ("hog", "Grab Memory", "edit", "Asks for 1.5 GB."),
    ("endless", "Endless Job", "edit", "A job that never ends."),
    (
        "gpu",
        "GPU Job",
        names::menu::EDIT,
        "A job that deletes splat 3, then colors by opacity and selects on the GPU.",
    ),
    (
        "bad-edit",
        "Bad Edit",
        names::menu::EDIT,
        "An edit that can't be made.",
    ),
    (
        "delete-select",
        "Delete and Select",
        names::menu::EDIT,
        "Deletes splats 3 and 4, then selects 3 to 5.",
    ),
    (
        "layer-edits",
        "Edit Layers",
        names::menu::EDIT,
        "Renames, moves, relights, copies and reduces layer 0, and doubles the scene.",
    ),
    (
        "add-cropped",
        "Add Cropped Layer",
        names::menu::EDIT,
        "Adds a hidden layer with a crop.",
    ),
    (
        "relabel",
        "Name Me",
        names::menu::EDIT,
        "Gets another name once it's run.",
    ),
    (
        "step-edits",
        "Edits in Steps",
        names::menu::EDIT,
        "Hides and locks a splat as one step, and deletes one in a step it cancels.",
    ),
    (
        "light-measure",
        "Light and Measure",
        names::menu::EDIT,
        "Keeps two measurements, changes and removes them, and brightens by a stop.",
    ),
    (
        "copy-materials",
        "Copy Materials",
        names::menu::EDIT,
        "Adds a triangle for each of the layer's materials, as it is and changed.",
    ),
    (
        "bad-layers",
        "Bad Layers",
        names::menu::EDIT,
        "Layers of meshes that can't be added.",
    ),
    (
        "spread-without",
        "Spread Without Meshes",
        names::menu::EDIT,
        "Spread Parts in a job that didn't ask for the meshes.",
    ),
    (
        "face-edits",
        "Face Edits",
        names::menu::EDIT,
        "Hides a face, splits the others off, and asks for faces that aren't there.",
    ),
    (
        "paint-without",
        "Paint Without Meshes",
        names::menu::EDIT,
        "Paints a face in a job that didn't ask for the meshes.",
    ),
    (
        "merge-two",
        "Merge Two",
        names::menu::EDIT,
        "Merges splats 1 and 2 into one.",
    ),
    (
        "count-brighter",
        "Count Brighter than Grey",
        names::menu::EDIT,
        "Counts the splats brighter than grey on the GPU, and says how many.",
    ),
    (
        "answer-events",
        "Answer Events",
        names::menu::EDIT,
        "Has every event answered with one of each thing, turned away or not.",
    ),
    (
        "ask-badly",
        "Ask Badly",
        names::menu::EDIT,
        "Asks for two file dialogs, and misuses the answer of the first.",
    ),
    (
        "view-badly",
        "View Badly",
        names::menu::EDIT,
        "Asks for views that can't be drawn, and misuses those that can.",
    ),
    (
        "paint-bend",
        "Paint and Bend",
        names::menu::EDIT,
        "Selects everything, paints splats 1 and 2, lifts the selection and locks splat 1.",
    ),
    (
        "soften-here",
        "Soften Here",
        names::menu::EDIT,
        "Soften View-Dependent Color, not in a job.",
    ),
    (
        "ask-app",
        "Ask the App",
        names::menu::VIEW,
        "Asks for a layer, a tool, a camera move, a transform and a notice.",
    ),
    (
        "heard",
        "Events Heard",
        names::menu::VIEW,
        "Says what the plugin heard happen.",
    ),
    (
        "describe-job",
        "Describe the Scene in a Job",
        names::menu::VIEW,
        "Describe the Scene, from a job's copy of the document.",
    ),
    (
        "soften-without",
        "Soften Without SH",
        names::menu::EDIT,
        "Soften View-Dependent Color in a job that didn't ask for the higher SH.",
    ),
    (
        "view-only-edit",
        "Edit in Passing",
        names::menu::VIEW,
        "Selects from an item that said it only changes the view.",
    ),
    (
        "standard-view",
        "Look Down",
        names::menu::VIEW_STANDARD_VIEWS,
        "A standard view of the plugin's own.",
    ),
];

/// Adds every menu item, those for the host's tests with the `misbehave`
/// feature, and keeps the handles of those it changes later.
pub fn register(app: &Registrar) -> Result<(), String> {
    let misbehaving: &[_] = if cfg!(feature = "misbehave") {
        &MISBEHAVING
    } else {
        &[]
    };
    // Before the items that go in it.
    app.add_submenu(BY_LOOK, "Select by Look", names::menu::EDIT)?;
    for &(id, label, menu, description) in ITEMS.iter().chain(misbehaving) {
        let item = app.add_menu_item(id, label, menu)?;
        item.set_description(description);
        match id {
            "by-opacity" => {
                item.set_checked(Some(false));
                item.set_view_only()?;
                *BY_OPACITY_ITEM.lock().unwrap() = Some(item);
            }
            "reach" => {
                item.set_checked_by(names::view_setting::VIEW_RINGS)?;
                item.set_view_only()?;
                item.add_shortcut("shift+o")?;
                item.set_group("example")?;
            }
            "faint-out" => tidy::keep(item),
            "view-only-edit" => item.set_view_only()?,
            "relabel" => {
                item.set_help("For the host's tests: run it to see its name change.")?;
                *RELABEL_ITEM.lock().unwrap() = Some(item);
            }
            "filter" => item.set_view_only()?,
            "copy-points" => {
                item.set_needs_selection(Some("Select some splats first."));
                item.set_view_only()?;
            }
            "paste-points" => item.set_clipboard(names::clipboard::PASTE)?,
            "save-points" => item.set_needs_selection(Some("Select some splats first.")),
            "level-axes" => {
                item.set_needs_selection(Some("Select some splats first."));
                item.set_view_only()?;
            }
            "grey" => {
                item.set_needs_selection(Some("Select some splats first."));
                // After the app's own buttons.
                item.set_selection_bar("Grey Out", 1000)?;
                item.set_icon(names::icon::DROP_HALF)?;
            }
            "show-hidden" => {
                item.set_enabled(false, Some(NOTHING_HIDDEN));
                *SHOW_HIDDEN_ITEM.lock().unwrap() = Some(item);
            }
            // On the tools rail too: deleting faint splats is a step of
            // cleaning up.
            "delete-faint" => {
                item.set_role(names::role::CLEAN_UP)?;
                item.set_icon(names::icon::BROOM)?;
                item.set_keywords(&["clean".into(), "transparent".into()])?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Greys Show Hidden Layers out unless `can`.
pub(crate) fn can_show_hidden(can: bool) {
    if let Some(item) = &*SHOW_HIDDEN_ITEM.lock().unwrap() {
        item.set_enabled(can, (!can).then_some(NOTHING_HIDDEN));
    }
}

/// Keeps the menu items' state in step with the scene: a scene opened may
/// hold layers Hide Other Layers hid (they're kept in it); a closed one
/// holds nothing, and its colors are gone.
pub(crate) fn hear(happened: &Happened) {
    match happened {
        Happened::Opened(_) => can_show_hidden(true),
        Happened::Closed => {
            can_show_hidden(false);
            *BY_OPACITY_ON.lock().unwrap() = false;
            if let Some(item) = &*BY_OPACITY_ITEM.lock().unwrap() {
                item.set_checked(Some(false));
            }
        }
        _ => {}
    }
}

/// Runs menu item `id`.
pub fn run(id: String, doc: &Document) -> Result<(), String> {
    match id.as_str() {
        "faint" => select_faint(doc),
        "faint-out" => tidy::toggle(doc),
        "filter" => app_control::show_panel("filter"),
        "copy-points" => clipboard::copy(doc),
        "paste-points" => clipboard::paste(),
        "add-point-files" => point_files::add_files(),
        "add-point-folder" => point_files::add_folder(),
        "save-points" => point_files::save_selection(),
        "seen-points" => seen_points::add(doc),
        "delete-faint" => edits::delete_faint(doc),
        "grey" => edits::grey_out(doc),
        "axes" => edits::add_axes(),
        "beads" => edits::add_beads(doc),
        "pyramid" => mesh_layers::add_pyramid(doc),
        "bad-layers" if cfg!(feature = "misbehave") => mesh_layers::bad_layers(doc),
        "copy-materials" if cfg!(feature = "misbehave") => mesh_layers::copy_materials(doc),
        "hide-small" => mesh_layers::hide_small(doc),
        "upward" => {
            start_job("Select Upward Faces", "upward", &[])?.set_meshes(true);
            Ok(())
        }
        "paint-faces" => {
            start_job("Paint Selected Faces", "paint-faces", &[])?.set_meshes(true);
            Ok(())
        }
        "face-edits" if cfg!(feature = "misbehave") => faces::face_edits(),
        "paint-without" if cfg!(feature = "misbehave") => {
            start_job("Paint Without Meshes", "face-edits", &[])?;
            Ok(())
        }
        "spread" => {
            start_job("Spread Parts", "spread", &[])?.set_meshes(true);
            Ok(())
        }
        "spread-without" if cfg!(feature = "misbehave") => {
            start_job("Spread Parts", "spread", &[])?;
            Ok(())
        }
        "describe" => scene::describe(doc),
        "golden" => scene::golden_hour(),
        "meters" => scene::scale_to_meters(doc),
        "hide-others" => scene::hide_others(doc),
        "show-hidden" => scene::show_hidden(doc),
        "ask-app" if cfg!(feature = "misbehave") => scene::ask_app(),
        "heard" if cfg!(feature = "misbehave") => scene::heard(),
        "standard-view" if cfg!(feature = "misbehave") => app_control::move_camera("top"),
        "describe-job" if cfg!(feature = "misbehave") => {
            start_job("Describe the Scene", "describe", &[])?;
            Ok(())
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
            let job = start_job("Soften View-Dependent Color", "soften", &[])?;
            job.set_sh_rest(true);
            Ok(())
        }
        "soften-here" if cfg!(feature = "misbehave") => edits::soften(doc),
        "soften-without" if cfg!(feature = "misbehave") => {
            start_job("Soften View-Dependent Color", "soften", &[])?;
            Ok(())
        }
        "bad-edit" if cfg!(feature = "misbehave") => edits::bad_edit(),
        "delete-select" if cfg!(feature = "misbehave") => edits::delete_then_select(),
        "layer-edits" if cfg!(feature = "misbehave") => edits::layer_edits(doc),
        "merge-two" if cfg!(feature = "misbehave") => edits::merge_two(doc),
        "light-measure" if cfg!(feature = "misbehave") => scene::light_and_measure(doc),
        "add-cropped" if cfg!(feature = "misbehave") => edits::add_cropped(doc),
        "relabel" if cfg!(feature = "misbehave") => {
            if let Some(item) = &*RELABEL_ITEM.lock().unwrap() {
                item.set_label("Named");
            }
            Ok(())
        }
        "step-edits" if cfg!(feature = "misbehave") => edits::step_edits(),
        "count-brighter" if cfg!(feature = "misbehave") => misbehave::count_brighter(),
        "answer-events" if cfg!(feature = "misbehave") => misbehave::answer_events(),
        "ask-badly" if cfg!(feature = "misbehave") => misbehave::ask_badly(),
        "view-badly" if cfg!(feature = "misbehave") => misbehave::view_badly(),
        "paint-bend" if cfg!(feature = "misbehave") => edits::paint_and_bend(doc),
        "brighter" => select_brighter(doc),
        // A job, for large clouds, that ends in GPU work.
        "brightest" => {
            start_job("Select Brightest 10%", "brightest", &[])?;
            Ok(())
        }
        "by-opacity" => toggle_colors(),
        "reach" => toggle_reach(),
        "turn" => looking::turn_a_quarter(doc),
        "level-axes" => looking::level_axes(doc),
        "measure-camera" => looking::measure_from_camera(),
        "describe-view" => looking::describe(doc),
        "view-only-edit" if cfg!(feature = "misbehave") => {
            selecting::select(&SplatSet::All, SelectionMode::Set, "Select All")
        }
        "loop" if cfg!(feature = "misbehave") => loop {
            std::hint::black_box(());
        },
        "panic" if cfg!(feature = "misbehave") => panic!("on purpose"),
        "hog" if cfg!(feature = "misbehave") => {
            let hog = vec![1u8; 3 << 29];
            app_control::status(&format!("{}", hog.len()))
        }
        "endless" | "gpu" if cfg!(feature = "misbehave") => {
            start_job(&id, &id, &[])?;
            Ok(())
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
        for (k, (&o, s)) in opacities.iter().zip(bits(&selectable)).enumerate() {
            // Stored before the sigmoid.
            if s && 1.0 / (1.0 + (-o).exp()) < FAINT {
                faint.push(start + k as u32);
            }
        }
    }
    faint
}

fn select_faint(doc: &Document) -> Result<(), String> {
    let faint = faint(doc);
    log(&format!("{} faint splats", faint.len()));
    app_control::status(&format!("{} faint splats", faint.len()))?;
    selecting::select(
        &SplatSet::Indices(faint),
        SelectionMode::Set,
        "Select Faint Splats",
    )
}

/// Works out the average brightness here, then lets the GPU compare each
/// splat with it.
fn select_brighter(doc: &Document) -> Result<(), String> {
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
    select_above(average, "Select Brighter than Average")
}

/// The brightness of the selectable splats among `count` from `start`, as
/// `BRIGHTER` works it out.
fn brightness(doc: &Document, start: u32, count: u32) -> Vec<f32> {
    let colors = doc.colors(start, count);
    let selectable = doc.selectable(start, count);
    let colors = colors.as_chunks::<3>().0.iter().zip(bits(&selectable));
    colors
        .filter(|(_, s)| *s)
        .map(|(dc, _)| {
            let rgb = dc.iter().map(|&c| (0.5 + SH_C0 * c).clamp(0.0, 1.0));
            rgb.zip([0.2126, 0.7152, 0.0722]).map(|(c, w)| c * w).sum()
        })
        .collect()
}

/// A selection, on the GPU, of the splats brighter than `threshold`.
pub(crate) fn select_above(threshold: f32, label: &str) -> Result<(), String> {
    let shader = Shader::new(BRIGHTER);
    shader.set_params(&[(threshold, 0.0, 0.0, 0.0)])?;
    selecting::select_by_filter(&shader, SelectionMode::Set, label)
}

/// The Select Brightest 10% job: finding how bright the brightest tenth
/// is takes every splat's brightness, held and partly sorted, too slow
/// for a menu item's call on a large cloud. The job hands back only that
/// threshold, in a GPU filter that the app runs once the job is done.
pub(crate) fn select_brightest(doc: &Document, progress: &Progress) -> Result<(), String> {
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
    app_control::status(&format!("Brighter than {threshold:.3}"))?;
    select_above(threshold, "Select Brightest 10%")
}

/// Rings on and the grid off, or back. Whether they're on is the view's to
/// say: the user may have turned them off in the view bar.
fn toggle_reach() -> Result<(), String> {
    use app_control::{set_view_setting, view_setting};
    use names::view_setting::{VIEW_GRID, VIEW_RINGS};
    let on = matches!(view_setting(VIEW_RINGS), Some(SettingValue::Flag(true)));
    set_view_setting(VIEW_RINGS, &SettingValue::Flag(!on))?;
    set_view_setting(VIEW_GRID, &SettingValue::Flag(on))
}

/// Draws the splats by opacity, or as they are again, and checks or
/// unchecks Color by Opacity to say which.
fn toggle_colors() -> Result<(), String> {
    let mut on = BY_OPACITY_ON.lock().unwrap();
    *on = !*on;
    if *on {
        app_control::show_splat_colors(&Shader::new(BY_OPACITY))?;
    } else {
        app_control::clear_splat_colors()?;
    }
    if let Some(item) = &*BY_OPACITY_ITEM.lock().unwrap() {
        item.set_checked(Some(*on));
    }
    Ok(())
}
