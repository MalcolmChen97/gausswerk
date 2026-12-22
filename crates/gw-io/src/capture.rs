//! Reading a capture: a COLMAP dataset folder with its sparse model and,
//! optionally, per-image depth and normal priors.
//!
//! The layout is the one COLMAP and trainers use:
//!
//! ```text
//! <root>/images/…            the photos (not read here)
//! <root>/sparse/0/…          cameras, images, points3D (.bin or .txt)
//! <root>/depth/<stem>.png    depth priors (also `depths/`, `depth_maps/`)
//! <root>/normals/<stem>.png  normal priors (also `normal/`, `normal_maps/`)
//! ```
//!
//! LichtFeld Studio writes priors this way (16-bit PNGs of MoGe-2 estimates,
//! depth min–max normalized per image) and `depth/depth_anchors.json` with a
//! per-image fit of the depth to the sparse points. Anchors are fitted on a
//! sample of images; the file's are used for all if they agree with those,
//! and otherwise every image is fitted (`priors.rs`).

use std::path::{Path, PathBuf};

use gw_core::capture::{Capture, Priors};
use gw_core::progress::{Cancelled, Span};

use crate::{IoError, colmap};

mod priors;
mod unread;
mod views;
pub use self::priors::{
    PriorImage, PriorKinds, PriorsDropped, add_priors, prior_depth, prior_normals, read_prior,
};
use self::priors::{anchor_depths, detect_normals, prior_file};
pub use self::unread::Unread;
pub use self::views::{CaptureViews, MapSize, ViewPick};

const DEPTH_DIRS: [&str; 4] = ["depth", "depths", "depth_maps", "depth_priors"];
const NORMAL_DIRS: [&str; 4] = ["normals", "normal", "normal_maps", "normal_priors"];
const ANCHORS_FILE: &str = "depth_anchors.json";

/// Images fitted to choose the depth reading and check the anchors file.
const SAMPLE_VIEWS: usize = 48;
/// Sparse points per image used for its anchor.
const ANCHOR_POINTS: usize = 4000;
/// Images sampled to work out the normals' convention.
const NORMAL_VIEWS: usize = 16;

/// Why reading a capture failed: a file problem, or the job was cancelled.
#[derive(Debug)]
pub enum CaptureError {
    Io(IoError),
    Cancelled,
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl From<IoError> for CaptureError {
    fn from(e: IoError) -> Self {
        Self::Io(e)
    }
}

impl From<Cancelled> for CaptureError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<std::io::Error> for CaptureError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.into())
    }
}

/// Where a dataset's parts are.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub root: PathBuf,
    pub model: PathBuf,
    pub depth: Option<PathBuf>,
    pub normals: Option<PathBuf>,
}

/// Finds the parts of the dataset at `picked`: the dataset folder itself,
/// or its model folder (`sparse/0`), whose dataset is then two levels up.
pub fn find_layout(picked: &Path) -> Option<Layout> {
    let (root, model) = if colmap::is_model_dir(picked) {
        // A model folder: the dataset is where `images/` is, if anywhere up.
        let root = picked
            .ancestors()
            .take(3)
            .find(|p| p.join("images").is_dir())
            .unwrap_or(picked);
        (root.to_path_buf(), picked.to_path_buf())
    } else {
        let model = [picked.join("sparse").join("0"), picked.join("sparse")]
            .into_iter()
            .find(|m| colmap::is_model_dir(m))?;
        (picked.to_path_buf(), model)
    };
    let find = |names: &[&str]| names.iter().map(|n| root.join(n)).find(|d| d.is_dir());
    Some(Layout {
        depth: find(&DEPTH_DIRS),
        normals: find(&NORMAL_DIRS),
        root,
        model,
    })
}

/// Reads the capture at `picked` (see [`find_layout`]), and which of the
/// priors it looked at didn't read: every depth map, unless the dataset has
/// anchors for them, and a sample of the normal maps.
pub fn read_capture(picked: &Path, progress: Span) -> Result<(Capture, Unread), CaptureError> {
    let layout = find_layout(picked)
        .ok_or_else(|| IoError::Invalid("no COLMAP model (sparse/0/cameras.bin or .txt)".into()))?;
    progress.set(0.02)?;
    let model = colmap::read_model_dir(&layout.model)?;
    progress.set(0.3)?;
    let mut capture = Capture {
        root: layout.root.to_string_lossy().into_owned(),
        lenses: model.lenses,
        views: model.views,
        points: model.points,
        priors: Priors::default(),
        alignment: None,
        frame: Default::default(),
    };
    for view in &mut capture.views {
        view.depth = layout
            .depth
            .as_deref()
            .and_then(|d| prior_file(&layout.root, d, &view.name));
        view.normal = layout
            .normals
            .as_deref()
            .and_then(|d| prior_file(&layout.root, d, &view.name));
    }
    let root = layout.root.clone();
    let mut unread = Unread::default();
    if let Some(depth_dir) = &layout.depth {
        let progress = progress.span(0.3, 0.85);
        anchor_depths(&mut capture, &root, depth_dir, &mut unread, progress)?;
    }
    progress.set(0.85)?;
    capture.priors.normals = detect_normals(&capture, &root, &mut unread);
    progress.set(1.0)?;
    Ok((capture, unread))
}

/// What [`export_moved`] wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exported {
    /// Files hard-linked to the original dataset's.
    pub linked: usize,
    /// Files copied (where a link couldn't be made, e.g. across drives).
    pub copied: usize,
}

/// Writes the dataset at `picked` (see [`find_layout`]) into the empty
/// folder `out`, moved by `sim`: its sparse model goes to `out/sparse/0`
/// transformed ([`colmap::transform_model`]), and its images, masks and
/// priors are hard-linked (copied if they can't be). Depth priors don't
/// change: they are normalized per image, and their anchors (fitted to the
/// sparse points) are left out, so trainers fit them again. LichtFeld checks
/// its anchors against the points anyway.
pub fn export_moved(
    picked: &Path,
    out: &Path,
    sim: &gw_core::capture::Similarity,
    progress: Span,
) -> Result<Exported, CaptureError> {
    let layout = find_layout(picked).ok_or_else(|| IoError::Invalid("no COLMAP model".into()))?;
    let (root, target) = (layout.root.canonicalize()?, out.canonicalize()?);
    if target.starts_with(&root) || root.starts_with(&target) {
        return Err(IoError::Invalid(
            "pick a folder outside the dataset for the moved copy".into(),
        )
        .into());
    }
    if std::fs::read_dir(out)?.next().is_some() {
        return Err(IoError::Invalid(format!("{} isn't empty", out.display())).into());
    }
    let model = colmap::transform_model(&colmap::ModelFiles::read(&layout.model)?, sim)?;
    progress.set(0.1)?;
    let sparse = out.join("sparse").join("0");
    std::fs::create_dir_all(&sparse)?;
    model.write(&sparse)?;
    progress.set(0.2)?;

    // Image folders (`images`, `images_2`, …) and masks sit in the root.
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&layout.root)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            p.is_dir() && (name.starts_with("images") || name.starts_with("mask"))
        })
        .collect();
    dirs.extend(layout.depth.iter().chain(&layout.normals).cloned());
    let mut files = Vec::new();
    for dir in &dirs {
        list_files(dir, &mut files)?;
    }
    files.retain(|f| f.file_name().is_none_or(|n| n != ANCHORS_FILE));
    let mut exported = Exported::default();
    let rest = progress.span(0.2, 1.0);
    for (k, file) in files.iter().enumerate() {
        rest.set(k as f32 / files.len() as f32)?;
        let relative = file.strip_prefix(&layout.root).unwrap_or(file);
        let to = out.join(relative);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::hard_link(file, &to).is_ok() {
            exported.linked += 1;
        } else {
            std::fs::copy(file, &to)?;
            exported.copied += 1;
        }
    }
    progress.set(1.0)?;
    Ok(exported)
}

/// Adds the files under `dir` (recursively) to `out`.
fn list_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            list_files(&entry.path(), out)?;
        } else {
            out.push(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
