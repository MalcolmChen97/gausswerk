//! Point lists (`points.rs`) read and saved where the user picks, by the
//! app's file dialogs:
//!
//! 1. A menu item asks for a dialog (`ask-files`, `ask-folder`, `ask-save`),
//!    which gives it an id.
//! 2. `answered` gets what was picked by that id (`picked`, `save-to`), and
//!    gives it to a job (`job.give`, `job.give-target`): reading many files,
//!    or a large one, takes longer than a call may.
//! 3. The job reads the files (`given`), with those in folders under a folder
//!    picked (the SDK's `every_file`), into one new layer, or writes the
//!    file (`given-target`, `save`).

use std::io::BufReader;
use std::sync::Mutex;

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::editing::{NewLayer, add_layer};
use crate::gausswerk::plugin::files::save;
use crate::gausswerk::plugin::job_control::{Progress, given, given_target, start_job};
use crate::gausswerk::plugin::requests::{ask_files, ask_folder, ask_save, picked, save_to};
use crate::gausswerk::plugin::splat_io::CloudBuilder;
use crate::{clipboard, points, thousands};

/// The extension of the lists read from a folder.
const LISTS: &str = ".xyz";

/// The name the jobs are given what was picked as.
const GIVEN: &str = "picked";

/// The dialogs asked for last, until they're answered.
struct Asked {
    /// For lists to add: files or a folder.
    add: Option<u64>,
    /// For where to save the selection.
    save: Option<u64>,
}

static ASKED: Mutex<Asked> = Mutex::new(Asked {
    add: None,
    save: None,
});

/// Add Point Files…
pub(crate) fn add_files() -> Result<(), String> {
    let id = ask_files("Point lists", &["xyz".into(), "txt".into()], true)?;
    ASKED.lock().unwrap().add = Some(id);
    Ok(())
}

/// Add Folder of Points…
pub(crate) fn add_folder() -> Result<(), String> {
    let id = ask_folder("Add every point list in a folder")?;
    ASKED.lock().unwrap().add = Some(id);
    Ok(())
}

/// Save Selection as Points…
pub(crate) fn save_selection() -> Result<(), String> {
    let id = ask_save("points.xyz", "Point list", "xyz")?;
    ASKED.lock().unwrap().save = Some(id);
    Ok(())
}

/// Starts the job for what was picked, if `id` is a dialog asked for here.
pub(crate) fn answered(id: u64) -> Option<Result<(), String>> {
    let mut asked = ASKED.lock().unwrap();
    if asked.add == Some(id) {
        asked.add = None;
        return Some(start_adding(id));
    }
    if asked.save == Some(id) {
        asked.save = None;
        return Some(start_saving(id));
    }
    None
}

fn start_adding(id: u64) -> Result<(), String> {
    // Cancelled: nothing to say, the user knows.
    let Some(files) = picked(id)? else {
        return Ok(());
    };
    start_job("Add Points", "add-points", &[])?.give(GIVEN, &files)
}

fn start_saving(id: u64) -> Result<(), String> {
    let Some(target) = save_to(id)? else {
        return Ok(());
    };
    start_job("Save Points", "save-points", &[])?.give_target(GIVEN, target)
}

/// The job that adds a layer of the points in every list picked.
pub(crate) fn add_job(progress: &Progress) -> Result<(), String> {
    let files = given(GIVEN)?;
    let mut paths = every_file(&files)?;
    // A folder may hold anything; files picked one by one are all meant.
    if paths.iter().any(|path| path.ends_with(LISTS)) {
        paths.retain(|path| path.ends_with(LISTS));
    }
    if paths.is_empty() {
        return Err(format!("no point lists ({LISTS}) in {}", files.name()));
    }
    let cloud = CloudBuilder::new();
    for (n, path) in paths.iter().enumerate() {
        progress.report(n as f32 / paths.len() as f32);
        let list = files.open(path)?;
        points::read_points(BufReader::new(Reader::new(&list)), &cloud, None)
            .map_err(|e| format!("{path}: {e}"))?;
    }
    add_layer(&NewLayer::new(&files.name()), cloud, true, "Add Points")?;
    app_control::status(&format!("{} point lists added", paths.len()))
}

/// The job that saves the selected splats as a point list.
pub(crate) fn save_job(doc: &Document) -> Result<(), String> {
    let target = given_target(GIVEN)?;
    clipboard::selected_lines(doc, |lines| target.write(lines.as_bytes()))?;
    let name = target.name();
    save(target)?;
    let count = thousands(doc.selected_count());
    app_control::status(&format!("{count} points saved to {name}"))
}
