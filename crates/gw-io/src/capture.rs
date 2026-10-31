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
//! per-image fit of the depth to the sparse points. We fit our own anchors on
//! a sample of images, use the file's for all if they agree, and otherwise
//! fit every image ourselves. See `docs/design/capture-priors.md`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use glam::{DVec2, Vec3};
use gw_core::capture::anchor::{self, AnchorSample, DepthAnchor, Distance, PriorSpace};
use gw_core::capture::depth::{self, ViewMap};
use gw_core::capture::normals::{self, NormalSample};
use gw_core::capture::{Capture, DepthReading, Lens, Priors, View};
use gw_core::progress::{Cancelled, Span};
use rayon::prelude::*;

use crate::IoError;
use crate::colmap;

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

/// Reads the capture at `picked` (see [`find_layout`]).
pub fn read_capture(picked: &Path, progress: Span) -> Result<Capture, CaptureError> {
    let layout = find_layout(picked).ok_or_else(|| {
        IoError::Invalid(format!(
            "no COLMAP model (sparse/0/cameras.bin or .txt) in {}",
            picked.display()
        ))
    })?;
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
    if let Some(depth_dir) = &layout.depth {
        anchor_depths(&mut capture, &root, depth_dir, progress.span(0.3, 0.85))?;
    }
    progress.set(0.85)?;
    capture.priors.normals = detect_normals(&capture, &root)?;
    progress.set(1.0)?;
    Ok(capture)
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
    let layout = find_layout(picked)
        .ok_or_else(|| IoError::Invalid(format!("no COLMAP model in {}", picked.display())))?;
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

/// The prior file for an image (`a/IMG_1.jpeg` → `<dir>/a/IMG_1.png`, or
/// `<dir>/a/IMG_1.jpeg.png`), relative to `root` with `/` separators.
fn prior_file(root: &Path, dir: &Path, image: &str) -> Option<String> {
    let image = Path::new(image);
    let candidates = [
        image.with_extension("png"),
        PathBuf::from(format!("{}.png", image.display())),
    ];
    let found = candidates
        .iter()
        .map(|c| dir.join(c))
        .find(|p| p.is_file())?;
    let relative = found.strip_prefix(root).unwrap_or(&found);
    Some(relative.to_string_lossy().replace('\\', "/"))
}

/// A prior image: 16-bit channels, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct PriorImage {
    pub width: u32,
    pub height: u32,
    pub channels: usize,
    pub data: Vec<u16>,
}

impl PriorImage {
    /// Channel `c` at pixel `(x, y)`, as 0..1.
    pub fn at(&self, x: u32, y: u32, c: usize) -> f32 {
        let i = (y as usize * self.width as usize + x as usize) * self.channels + c;
        self.data[i] as f32 / 65535.0
    }

    /// The pixel a (continuous) pixel position falls in, if inside.
    pub fn pixel(&self, p: DVec2) -> Option<(u32, u32)> {
        (p.x >= 0.0 && p.y >= 0.0 && p.x < self.width as f64 && p.y < self.height as f64)
            .then_some((p.x as u32, p.y as u32))
    }
}

/// Reads a depth (1 channel) or normal (3 channels) prior image; 8-bit
/// images are scaled to 16 bits.
pub fn read_prior(path: &Path, channels: usize) -> Result<PriorImage, IoError> {
    let image =
        image::open(path).map_err(|e| IoError::Invalid(format!("{}: {e}", path.display())))?;
    let (width, height) = (image.width(), image.height());
    let data = match channels {
        1 => image.into_luma16().into_raw(),
        _ => image.into_rgb16().into_raw(),
    };
    Ok(PriorImage {
        width,
        height,
        channels: if channels == 1 { 1 } else { 3 },
        data,
    })
}

/// A view's depth prior as camera z at the pixel centers of `lens` (the
/// view's lens at a depth map's size), row by row, NaN where the prior has no
/// estimate: read from its file and mapped through the view's anchor.
/// `Ok(None)` if the view has no prior or no anchor.
pub fn prior_depth(
    capture: &Capture,
    view: &View,
    lens: &Lens,
) -> Result<Option<Vec<f32>>, IoError> {
    let (Some(file), Some(anchor), Some((reading, _))) =
        (&view.depth, &view.anchor, capture.priors.depth)
    else {
        return Ok(None);
    };
    let image = read_prior(&Path::new(&capture.root).join(file), 1)?;
    // Both are the photo's lens scaled, so pixels map by the size ratio.
    let ratio = DVec2::new(
        image.width as f64 / lens.width as f64,
        image.height as f64 / lens.height as f64,
    );
    let mut out = Vec::with_capacity((lens.width * lens.height) as usize);
    for y in 0..lens.height {
        for x in 0..lens.width {
            let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
            let z = image
                .pixel(p * ratio)
                .and_then(|(px, py)| anchor.depth(image.at(px, py, 0)))
                .and_then(|d| match reading.distance {
                    Distance::Z => Some(d),
                    Distance::Ray => depth::ray_to_z(lens, p, d),
                });
            out.push(z.unwrap_or(f32::NAN));
        }
    }
    Ok(Some(out))
}

/// A view's normal prior as camera-space (OpenCV) unit normals at the pixel
/// centers of `lens` (the view's lens at a depth map's size), row by row,
/// zero where the prior has none. `Ok(None)` if the view has no normal prior
/// or the capture's normals have no known convention.
pub fn prior_normals(
    capture: &Capture,
    view: &View,
    lens: &Lens,
) -> Result<Option<Vec<Vec3>>, IoError> {
    let (Some(file), Some(detected)) = (&view.normal, capture.priors.normals) else {
        return Ok(None);
    };
    let image = read_prior(&Path::new(&capture.root).join(file), 3)?;
    let camera_from_world = capture.dataset_camera_from_world(view).as_quat();
    let ratio = DVec2::new(
        image.width as f64 / lens.width as f64,
        image.height as f64 / lens.height as f64,
    );
    let mut out = Vec::with_capacity((lens.width * lens.height) as usize);
    for y in 0..lens.height {
        for x in 0..lens.width {
            let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
            let n = image.pixel(p * ratio).and_then(|(px, py)| {
                let encoded = [0, 1, 2].map(|c| image.at(px, py, c));
                detected.convention.decode(encoded, camera_from_world)
            });
            out.push(n.unwrap_or(Vec3::ZERO));
        }
    }
    Ok(Some(out))
}

/// Which priors [`add_priors`] adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorKinds {
    pub depth: bool,
    pub normals: bool,
}

/// How many views' priors [`add_priors`] dropped: they disagreed with the
/// splats (depth even refit), or their file couldn't be read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PriorsDropped {
    pub depth: usize,
    pub normals: usize,
}

/// Adds each view's priors to its map: the depth prior where the splats
/// show no surface, refit to the map's depth (`ViewMap::add_prior`), then
/// the normal prior where there's a surface (`ViewMap::add_normals`).
/// `maps[i]` is the map of `capture.views[i]`, if it was rendered.
pub fn add_priors(
    capture: &Capture,
    maps: &mut [Option<ViewMap>],
    kinds: PriorKinds,
    progress: Span,
) -> Result<PriorsDropped, Cancelled> {
    let mut jobs: Vec<(&View, &mut ViewMap)> = capture
        .views
        .iter()
        .zip(maps.iter_mut())
        .filter_map(|(view, map)| Some((view, map.as_mut()?)))
        .collect();
    let total = jobs.len().max(1);
    let done = AtomicUsize::new(0);
    let (depth_dropped, normals_dropped) = (AtomicUsize::new(0), AtomicUsize::new(0));
    jobs.par_iter_mut().try_for_each(|(view, map)| {
        let drop = |count: &AtomicUsize| count.fetch_add(1, Ordering::Relaxed);
        if kinds.depth {
            let added = match prior_depth(capture, view, &map.lens) {
                Ok(Some(prior)) => map.add_prior(&prior),
                Ok(None) => true,
                Err(_) => false,
            };
            if !added {
                drop(&depth_dropped);
            }
        }
        if kinds.normals {
            let added = match prior_normals(capture, view, &map.lens) {
                Ok(Some(normals)) => map.add_normals(&normals),
                Ok(None) => true,
                Err(_) => false,
            };
            if !added {
                drop(&normals_dropped);
            }
        }
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.set(d as f32 / total as f32)
    })?;
    Ok(PriorsDropped {
        depth: depth_dropped.into_inner(),
        normals: normals_dropped.into_inner(),
    })
}

/// The lens of a view for a prior image of a different size than the photo.
fn lens_for(capture: &Capture, view: &View, image: &PriorImage) -> Lens {
    let lens = capture.lens(view);
    if (lens.width, lens.height) == (image.width, image.height) {
        lens.clone()
    } else {
        lens.scaled(image.width, image.height)
    }
}

/// The anchor samples of a view: its reliable sparse points with the depth
/// prior's value at their pixels.
fn anchor_samples(capture: &Capture, view: &View, depth: &PriorImage) -> Vec<AnchorSample> {
    let lens = lens_for(capture, view, depth);
    let points = &capture.points;
    let reliable: Vec<u32> = view
        .observed
        .iter()
        .copied()
        .filter(|&i| points.is_reliable(i as usize))
        .collect();
    let stride = (reliable.len() / ANCHOR_POINTS).max(1);
    reliable
        .iter()
        .step_by(stride)
        .filter_map(|&i| {
            let p = view.pose.to_camera(points.positions[i as usize].as_dvec3());
            let (x, y) = depth.pixel(lens.project(p)?)?;
            Some(AnchorSample {
                value: depth.at(x, y, 0),
                z: p.z as f32,
                ray: p.length() as f32,
            })
        })
        .collect()
}

/// Evenly spread indices of up to `n` of the views that pass `keep`.
fn sample_views(views: &[View], n: usize, keep: impl Fn(&View) -> bool) -> Vec<usize> {
    let all: Vec<usize> = (0..views.len()).filter(|&i| keep(&views[i])).collect();
    if all.len() <= n {
        return all;
    }
    (0..n).map(|k| all[k * all.len() / n]).collect()
}

/// Works out how the depth priors read and gives every view with a depth
/// prior its anchor.
fn anchor_depths(
    capture: &mut Capture,
    root: &Path,
    depth_dir: &Path,
    progress: Span,
) -> Result<(), CaptureError> {
    let sampled = sample_views(&capture.views, SAMPLE_VIEWS, |v| v.depth.is_some());
    if sampled.is_empty() {
        return Ok(());
    }
    // Samples of the sampled views, read in parallel.
    let mut jobs: Vec<(usize, Vec<AnchorSample>)> =
        sampled.iter().map(|&i| (i, Vec::new())).collect();
    let done = Mutex::new(0usize);
    let total = jobs.len();
    let capture_ref = &*capture;
    let first = progress.span(0.0, 0.4);
    jobs.par_iter_mut().try_for_each(|(i, samples)| {
        let view = &capture_ref.views[*i];
        let path = root.join(view.depth.as_deref().unwrap_or_default());
        // A broken file just leaves its view out.
        if let Ok(depth) = read_prior(&path, 1) {
            *samples = anchor_samples(capture_ref, view, &depth);
        }
        let mut done = done.lock().unwrap();
        *done += 1;
        first.set(*done as f32 / total as f32)
    })?;
    let images: Vec<Vec<AnchorSample>> = jobs.iter().map(|(_, s)| s.clone()).collect();
    let Some((reading, error)) = anchor::choose_reading(&images) else {
        return Ok(());
    };
    capture.priors.depth = Some((reading, error));

    // The dataset's own anchors, if they hold up on our samples.
    if let Some(file) = read_anchors_file(&depth_dir.join(ANCHORS_FILE))
        && anchors_agree(capture, &file, &jobs, reading, error)
    {
        for view in &mut capture.views {
            if view.depth.is_some() {
                view.anchor = file.get(&view.name).copied();
            }
        }
        capture.priors.anchors_from_file = true;
    }

    // We fit the views the file has no anchor for (all of them without one).
    let mut all: Vec<(usize, Option<DepthAnchor>)> = (0..capture.views.len())
        .filter(|&i| capture.views[i].depth.is_some() && capture.views[i].anchor.is_none())
        .map(|i| (i, None))
        .collect();
    let total = all.len();
    let done = Mutex::new(0usize);
    let rest = progress.span(0.4, 1.0);
    let capture_ref = &*capture;
    all.par_iter_mut().try_for_each(|(i, anchor)| {
        let view = &capture_ref.views[*i];
        let path = root.join(view.depth.as_deref().unwrap_or_default());
        if let Ok(depth) = read_prior(&path, 1) {
            *anchor = anchor::fit(&anchor_samples(capture_ref, view, &depth), reading);
        }
        let mut done = done.lock().unwrap();
        *done += 1;
        rest.set(*done as f32 / total as f32)
    })?;
    for (i, anchor) in all {
        capture.views[i].anchor = anchor;
    }
    Ok(())
}

/// LichtFeld's `depth_anchors.json`: per image name, `model` (1 = depth,
/// 0 = disparity), `scale`, `shift` and `valid`.
fn read_anchors_file(path: &Path) -> Option<HashMap<String, DepthAnchor>> {
    let bytes = std::fs::read(path).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let entries = json.get("anchors")?.as_object()?;
    let anchors: HashMap<String, DepthAnchor> = entries
        .iter()
        .filter_map(|(name, a)| {
            if !a.get("valid")?.as_bool()? {
                return None;
            }
            let space = match a.get("model")?.as_i64()? {
                0 => PriorSpace::Disparity,
                1 => PriorSpace::Depth,
                _ => return None,
            };
            Some((
                name.clone(),
                DepthAnchor {
                    space,
                    scale: a.get("scale")?.as_f64()? as f32,
                    shift: a.get("shift")?.as_f64()? as f32,
                    error: 0.0,
                    samples: a.get("samples").and_then(|s| s.as_u64()).unwrap_or(0) as u32,
                },
            ))
        })
        .collect();
    (!anchors.is_empty()).then_some(anchors)
}

/// Whether the file's anchors fit our samples about as well as our own fits
/// (median over the sampled views within 1.5 × ours + 1 %).
fn anchors_agree(
    capture: &Capture,
    file: &HashMap<String, DepthAnchor>,
    samples: &[(usize, Vec<AnchorSample>)],
    reading: DepthReading,
    our_error: f32,
) -> bool {
    let mut errors: Vec<f32> = samples
        .iter()
        .filter(|(_, s)| s.len() >= anchor::MIN_SAMPLES)
        .filter_map(|(i, s)| {
            let a = file.get(&capture.views[*i].name)?;
            let mut e: Vec<f32> = s
                .iter()
                .map(|s| {
                    let d = match reading.distance {
                        anchor::Distance::Z => s.z,
                        anchor::Distance::Ray => s.ray,
                    };
                    a.depth(s.value).map_or(1.0, |p| (p - d).abs() / d)
                })
                .collect();
            let mid = e.len() / 2;
            Some(*e.select_nth_unstable_by(mid, f32::total_cmp).1)
        })
        .collect();
    if errors.is_empty() {
        return false;
    }
    let mid = errors.len() / 2;
    let median = *errors.select_nth_unstable_by(mid, f32::total_cmp).1;
    log::info!("capture: depth anchors file {median:.4} vs ours {our_error:.4}");
    median <= our_error * 1.5 + 0.01
}

/// Works out the normal priors' convention from a few views, with normals
/// from their depth priors as references where those are anchored.
fn detect_normals(
    capture: &Capture,
    root: &Path,
) -> Result<Option<normals::DetectedConvention>, CaptureError> {
    let sampled = sample_views(&capture.views, NORMAL_VIEWS, |v| v.normal.is_some());
    if sampled.is_empty() {
        return Ok(None);
    }
    let reading = capture.priors.depth.map(|(r, _)| r);
    let mut jobs: Vec<(usize, Vec<NormalSample>)> =
        sampled.iter().map(|&i| (i, Vec::new())).collect();
    jobs.par_iter_mut().for_each(|(i, samples)| {
        let view = &capture.views[*i];
        let Ok(normal) = read_prior(&root.join(view.normal.as_deref().unwrap_or_default()), 3)
        else {
            return;
        };
        let depth = match (&view.depth, view.anchor, reading) {
            (Some(file), Some(anchor), Some(reading)) => read_prior(&root.join(file), 1)
                .ok()
                .map(|d| (d, anchor, reading)),
            _ => None,
        };
        *samples = normal_samples(capture, view, &normal, depth.as_ref());
    });
    let samples: Vec<NormalSample> = jobs.into_iter().flat_map(|(_, s)| s).collect();
    Ok(normals::detect(&samples))
}

/// Pixels of a view's normal prior on a 64 × 64 grid, with the depth's
/// normal there as the reference if the depth is given.
fn normal_samples(
    capture: &Capture,
    view: &View,
    normal: &PriorImage,
    depth: Option<&(PriorImage, DepthAnchor, DepthReading)>,
) -> Vec<NormalSample> {
    let lens = lens_for(capture, view, normal);
    let camera_from_world = capture.dataset_camera_from_world(view).as_quat();
    const GRID: u32 = 64;
    let mut out = Vec::new();
    for gy in 0..GRID {
        for gx in 0..GRID {
            let x = (gx * 2 + 1) * normal.width / (GRID * 2);
            let y = (gy * 2 + 1) * normal.height / (GRID * 2);
            let encoded = [normal.at(x, y, 0), normal.at(x, y, 1), normal.at(x, y, 2)];
            // Untouched pixels (no estimate) hold (0.5, 0.5, 0.5).
            if encoded.iter().all(|c| (c - 0.5).abs() < 0.01) {
                continue;
            }
            let center = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
            let Some(ray) = lens.ray(center) else {
                continue;
            };
            let reference = depth.and_then(|(d, anchor, reading)| {
                // The depth image may be another size than the normals.
                let to_depth = DVec2::new(
                    d.width as f64 / normal.width as f64,
                    d.height as f64 / normal.height as f64,
                );
                depth_normal(
                    &lens_for(capture, view, d),
                    d,
                    *anchor,
                    *reading,
                    center * to_depth,
                )
            });
            out.push(NormalSample {
                encoded,
                ray: ray.as_vec3(),
                camera_from_world,
                reference,
            });
        }
    }
    out
}

/// The camera-space normal of a depth prior's surface at a pixel position,
/// from the points two pixels to each side, facing the camera. `None` at
/// depth edges (neighbours more than 3 % apart) and where there's no depth.
fn depth_normal(
    lens: &Lens,
    depth: &PriorImage,
    anchor: DepthAnchor,
    reading: DepthReading,
    at: DVec2,
) -> Option<Vec3> {
    let point = |offset: DVec2| -> Option<Vec3> {
        let p = at + offset;
        let (x, y) = depth.pixel(p)?;
        let ray = lens
            .ray(DVec2::new(x as f64 + 0.5, y as f64 + 0.5))?
            .as_vec3();
        let d = anchor.depth(depth.at(x, y, 0))?;
        let along = match reading.distance {
            anchor::Distance::Ray => d,
            anchor::Distance::Z => d / ray.z,
        };
        Some(ray * along)
    };
    let c = point(DVec2::ZERO)?;
    let [l, r, u, b] =
        [(-2.0, 0.0), (2.0, 0.0), (0.0, -2.0), (0.0, 2.0)].map(|(x, y)| point(DVec2::new(x, y)));
    let (l, r, u, b) = (l?, r?, u?, b?);
    let near = |p: Vec3| (p.length() - c.length()).abs() < 0.03 * c.length();
    if !(near(l) && near(r) && near(u) && near(b)) {
        return None;
    }
    let n = (r - l).cross(b - u).try_normalize()?;
    Some(if n.dot(c) < 0.0 { n } else { -n })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use glam::{DQuat, DVec3};
    use gw_core::capture::anchor::Distance;
    use gw_core::capture::{Distortion, LensModel, NormalConvention, Pose, SparsePoints};

    /// A dataset as LichtFeld writes one for a distorted lens: a slanted
    /// wall (`n · p = 8`) seen by OPENCV cameras, depth priors holding the
    /// ray distance min–max normalized per image, normals in OpenCV camera
    /// space, no anchors file.
    pub(crate) fn write_dataset(dir: &Path) {
        let n = DVec3::new(0.2, -0.1, 1.0).normalize();
        let lens = Lens::new(
            LensModel::OpenCv,
            160,
            120,
            DVec2::new(150.0, 151.0),
            DVec2::new(81.0, 59.0),
            Distortion {
                radial: [-0.15, 0.04, 0.0],
                tangential: [0.002, -0.001],
                ..Default::default()
            },
        );
        let mut views = Vec::new();
        for k in 0..12 {
            let f = |s: f64| ((k as f64 * s).fract() - 0.5) * 2.0;
            views.push(View {
                name: format!("img_{k:02}.jpg"),
                lens: 0,
                pose: Pose {
                    rotation: DQuat::from_rotation_y(0.25 * f(0.618))
                        * DQuat::from_rotation_x(0.2 * f(0.414))
                        * DQuat::from_rotation_z(0.3 * f(0.271)),
                    translation: DVec3::new(f(0.732), f(0.123), 0.5 * f(0.9)),
                },
                observed: Vec::new(),
                depth: None,
                normal: None,
                anchor: None,
            });
        }
        // Points on the wall, observed where they're imaged.
        let mut points = SparsePoints::default();
        for i in 0..3000 {
            let f = |s: f64| ((i as f64 * s).fract() - 0.5) * 2.0;
            let (a, b) = (f(0.618) * 6.0, f(0.414) * 5.0);
            let t1 = n.cross(DVec3::Y).normalize();
            let t2 = n.cross(t1);
            let p = n * 8.0 + t1 * a + t2 * b;
            let index = points.len() as u32;
            for v in &mut views {
                if let Some(px) = lens.project(v.pose.to_camera(p))
                    && lens.contains(px)
                {
                    v.observed.push(index);
                }
            }
            points.positions.push(p.as_vec3());
            points.colors.push([128; 3]);
            points.errors.push(0.5);
            points.tracks.push(4);
        }
        let model = colmap::Model {
            lenses: vec![lens.clone()],
            views: views.clone(),
            points,
        };
        let files = colmap::write_model_txt(&model);
        let sparse = dir.join("sparse").join("0");
        std::fs::create_dir_all(&sparse).unwrap();
        std::fs::write(sparse.join("cameras.txt"), files.cameras).unwrap();
        std::fs::write(sparse.join("images.txt"), files.images).unwrap();
        std::fs::write(sparse.join("points3D.txt"), files.points).unwrap();
        for sub in ["images", "depth", "normals"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }

        for v in &views {
            // Wall in camera space: n_c · p = d_c.
            let n_c = v.pose.rotation * n;
            let d_c = 8.0 + n_c.dot(v.pose.translation);
            let mut dist = vec![0.0; 160 * 120];
            for y in 0..120 {
                for x in 0..160 {
                    let ray = lens
                        .ray(DVec2::new(x as f64 + 0.5, y as f64 + 0.5))
                        .unwrap();
                    dist[y * 160 + x] = d_c / n_c.dot(ray);
                }
            }
            let (lo, hi) = dist
                .iter()
                .fold((f64::MAX, f64::MIN), |(l, h), &d| (l.min(d), h.max(d)));
            let depth = image::ImageBuffer::<image::Luma<u16>, _>::from_fn(160, 120, |x, y| {
                let d = dist[(y * 160 + x) as usize];
                image::Luma([((0.02 + 0.98 * (d - lo) / (hi - lo)) * 65535.0).round() as u16])
            });
            let stem = v.name.trim_end_matches(".jpg");
            depth
                .save(dir.join("depth").join(format!("{stem}.png")))
                .unwrap();
            // Facing the camera: the wall's normal points away from it.
            let facing = -n_c;
            let normal = image::ImageBuffer::<image::Rgb<u16>, _>::from_pixel(
                160,
                120,
                image::Rgb(
                    facing
                        .to_array()
                        .map(|c| ((c * 0.5 + 0.5) * 65535.0).round() as u16),
                ),
            );
            normal
                .save(dir.join("normals").join(format!("{stem}.png")))
                .unwrap();
        }
    }

    #[test]
    fn distorted_lens_priors_read_as_ray_distances() {
        let dir = std::env::temp_dir().join(format!("gw_capture_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_dataset(&dir);
        let progress = gw_core::progress::Progress::default();
        let capture = read_capture(&dir, progress.span(0.0, 1.0)).unwrap();
        // The priors at a smaller map's pixels, as camera z: on the wall.
        let n = DVec3::new(0.2, -0.1, 1.0).normalize();
        for view in capture.views.iter().take(3) {
            let lens = capture.lens(view).scaled(80, 60);
            let z = prior_depth(&capture, view, &lens).unwrap().unwrap();
            let n_c = view.pose.rotation * n;
            let d_c = 8.0 + n_c.dot(view.pose.translation);
            let mut checked = 0;
            for y in 0..60 {
                for x in 0..80 {
                    let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                    let ray = lens.ray(p).unwrap();
                    let want = (d_c / n_c.dot(ray) * ray.z) as f32;
                    let got = z[y * 80 + x];
                    if got.is_finite() {
                        checked += 1;
                        assert!(
                            (got - want).abs() < 0.01 * want,
                            "{x}, {y}: {got} vs {want}"
                        );
                    }
                }
            }
            assert!(checked > 4000, "{checked}");
            // The normal priors: the wall's normal, in camera space.
            let normals = prior_normals(&capture, view, &lens).unwrap().unwrap();
            let known: Vec<&Vec3> = normals.iter().filter(|v| **v != Vec3::ZERO).collect();
            assert!(known.len() > 4000, "{}", known.len());
            for v in known {
                assert!(v.as_dvec3().dot(n_c).abs() > 0.999, "{v}");
            }
        }
        // Maps whose splats show the wall take the normals.
        let mut maps: Vec<Option<ViewMap>> = capture
            .views
            .iter()
            .map(|view| {
                let lens = capture.lens(view).scaled(80, 60);
                let z = prior_depth(&capture, view, &lens).unwrap().unwrap();
                Some(ViewMap::from_depth(view.pose, lens, z))
            })
            .collect();
        let kinds = PriorKinds {
            depth: false,
            normals: true,
        };
        let dropped = add_priors(&capture, &mut maps, kinds, progress.span(0.0, 1.0)).unwrap();
        assert_eq!(dropped, PriorsDropped::default());
        assert!(maps.iter().flatten().all(|m| !m.normals.is_empty()));
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(capture.views.len(), 12);
        assert_eq!(capture.lenses[0].model, LensModel::OpenCv);
        assert_eq!(capture.views_with_depth(), 12);
        let (reading, error) = capture.priors.depth.unwrap();
        assert_eq!(reading, DepthReading::new(PriorSpace::Depth, Distance::Ray));
        assert!(error < 0.005, "{error}");
        assert!(!capture.priors.anchors_from_file);
        assert_eq!(capture.anchored_views(), 12);
        let normals = capture.priors.normals.unwrap();
        assert_eq!(
            normals.convention,
            NormalConvention::OPENCV_CAMERA,
            "{normals:?}"
        );
        assert!(normals.by_reference && normals.score > 0.99, "{normals:?}");
    }

    #[test]
    fn moved_exports_read_back_moved() {
        let base = std::env::temp_dir().join(format!("gw_capture_export_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (dir, out) = (base.join("dataset"), base.join("moved"));
        write_dataset(&dir);
        std::fs::write(dir.join("depth").join(ANCHORS_FILE), "{}").unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let sim = gw_core::capture::Similarity {
            scale: 3.0,
            rotation: DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2),
            translation: DVec3::new(0.0, 0.0, 5.0),
        };
        let progress = gw_core::progress::Progress::default();
        // Not into the dataset itself.
        let inside = dir.join("moved");
        std::fs::create_dir_all(&inside).unwrap();
        assert!(export_moved(&dir, &inside, &sim, progress.span(0.0, 1.0)).is_err());
        std::fs::remove_dir(&inside).unwrap();

        let exported = export_moved(&dir, &out, &sim, progress.span(0.0, 1.0)).unwrap();
        // 12 photos' depth and normal priors (the empty images folder has none).
        assert_eq!(exported.linked + exported.copied, 24);
        assert!(!out.join("depth").join(ANCHORS_FILE).exists());
        // Not again: the folder isn't empty now.
        assert!(export_moved(&dir, &out, &sim, progress.span(0.0, 1.0)).is_err());

        let before = read_capture(&dir, progress.span(0.0, 1.0)).unwrap();
        let after = read_capture(&out, progress.span(0.0, 1.0)).unwrap();
        assert_eq!(after.views.len(), before.views.len());
        assert_eq!(after.anchored_views(), 12);
        assert_eq!(after.priors.normals, before.priors.normals);
        for (a, b) in after.views.iter().zip(&before.views) {
            assert!((a.pose.center() - sim.point(b.pose.center())).length() < 1e-9);
            // Depth scales with the world.
            let (a, b) = (a.anchor.unwrap(), b.anchor.unwrap());
            assert!((a.depth(0.5).unwrap() / b.depth(0.5).unwrap() - 3.0).abs() < 0.01);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `GAUSSWERK_TEST_CAPTURE=<dataset folder> cargo test --release -p gw-io
    /// -- --ignored --nocapture real_capture` reads a real dataset and prints
    /// what it found.
    #[test]
    #[ignore]
    fn real_capture() {
        let Ok(dir) = std::env::var("GAUSSWERK_TEST_CAPTURE") else {
            eprintln!("GAUSSWERK_TEST_CAPTURE not set");
            return;
        };
        let progress = gw_core::progress::Progress::default();
        let start = std::time::Instant::now();
        let capture = read_capture(Path::new(&dir), progress.span(0.0, 1.0)).unwrap();
        eprintln!(
            "{} views, {} lenses ({}), {} points, {} with depth, {} with normals, {} anchored in {:.2?}",
            capture.views.len(),
            capture.lenses.len(),
            capture.lenses[0].model.name(),
            capture.points.len(),
            capture.views_with_depth(),
            capture.views_with_normals(),
            capture.anchored_views(),
            start.elapsed()
        );
        eprintln!("priors: {:?}", capture.priors);
        let v = &capture.views[0];
        eprintln!("{}: {:?}, {} observed", v.name, v.anchor, v.observed.len());
    }

    /// `GAUSSWERK_TEST_CAPTURE=<dataset folder> GAUSSWERK_TEST_SPLATS=<.ply>
    /// cargo test --release -p gw-io -- --ignored --nocapture real_frame`
    /// finds the frame that lines the capture up with the splats, then again
    /// with the capture given a quarter turn about X, which it must undo.
    #[test]
    #[ignore]
    fn real_frame() {
        use gw_core::capture::frame::find_frame;
        let (Ok(dir), Ok(ply)) = (
            std::env::var("GAUSSWERK_TEST_CAPTURE"),
            std::env::var("GAUSSWERK_TEST_SPLATS"),
        ) else {
            eprintln!("GAUSSWERK_TEST_CAPTURE or GAUSSWERK_TEST_SPLATS not set");
            return;
        };
        let progress = gw_core::progress::Progress::default();
        let capture = read_capture(Path::new(&dir), progress.span(0.0, 1.0)).unwrap();
        let splats = crate::read_splat_ply(&std::fs::read(&ply).unwrap()).unwrap();
        let stride = splats.positions.len().div_ceil(4_000_000).max(1);
        let centers: Vec<[f32; 3]> = splats.positions.iter().step_by(stride).copied().collect();
        drop(splats);
        eprintln!("as read: {:?}", capture.alignment(&centers));

        let start = std::time::Instant::now();
        let fit = find_frame(&capture, &centers, progress.span(0.0, 1.0))
            .unwrap()
            .unwrap();
        let moved = capture.moved(&fit.delta);
        eprintln!(
            "found {fit:?} in {:.2?}: {:?}",
            start.elapsed(),
            moved.alignment(&centers)
        );

        let turn = gw_core::capture::Similarity {
            rotation: DQuat::from_rotation_x(std::f64::consts::FRAC_PI_2),
            ..gw_core::capture::Similarity::IDENTITY
        };
        let turned = moved.moved(&turn);
        let fit = find_frame(&turned, &centers, progress.span(0.0, 1.0))
            .unwrap()
            .unwrap();
        eprintln!("after a quarter turn: {fit:?}");
        let back = turned.moved(&fit.delta).frame;
        assert!(
            back.abs_diff_eq(&moved.frame, 1e-3, 1e-3, 1e-3 * fit.delta.scale),
            "{back:?} vs {:?}",
            moved.frame
        );
    }

    /// `GAUSSWERK_TEST_CAPTURE=<dataset folder> GAUSSWERK_TEST_EXPORT=<empty
    /// folder> cargo test --release -p gw-io -- --ignored --nocapture
    /// real_export` exports a real dataset scaled ×2, turned and shifted, and
    /// checks it reads back moved.
    #[test]
    #[ignore]
    fn real_export() {
        let (Ok(dir), Ok(out)) = (
            std::env::var("GAUSSWERK_TEST_CAPTURE"),
            std::env::var("GAUSSWERK_TEST_EXPORT"),
        ) else {
            eprintln!("GAUSSWERK_TEST_CAPTURE or GAUSSWERK_TEST_EXPORT not set");
            return;
        };
        let sim = gw_core::capture::Similarity {
            scale: 2.0,
            rotation: DQuat::from_rotation_z(0.3),
            translation: DVec3::new(1.0, 2.0, 3.0),
        };
        let progress = gw_core::progress::Progress::default();
        let start = std::time::Instant::now();
        let exported = export_moved(
            Path::new(&dir),
            Path::new(&out),
            &sim,
            progress.span(0.0, 1.0),
        )
        .unwrap();
        eprintln!("{exported:?} in {:.2?}", start.elapsed());
        let before = read_capture(Path::new(&dir), progress.span(0.0, 1.0)).unwrap();
        let after = read_capture(Path::new(&out), progress.span(0.0, 1.0)).unwrap();
        assert_eq!(after.views.len(), before.views.len());
        assert_eq!(after.views_with_depth(), before.views_with_depth());
        assert_eq!(after.views_with_normals(), before.views_with_normals());
        let worst = after
            .views
            .iter()
            .zip(&before.views)
            .map(|(a, b)| (a.pose.center() - sim.point(b.pose.center())).length())
            .fold(0.0, f64::max);
        eprintln!(
            "worst camera offset {worst:e}; depth {:?} vs {:?}; normals {:?}",
            after.priors.depth, before.priors.depth, after.priors.normals
        );
        assert!(worst < 1e-6);
    }
}
