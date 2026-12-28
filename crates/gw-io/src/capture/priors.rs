//! A capture's depth and normal priors: reading their images, how their
//! depths read (the anchors), the normals' convention, and adding them to
//! the views' maps.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use glam::{DVec2, Vec3};
use gw_core::capture::anchor::{self, AnchorSample, DepthAnchor, Distance, PriorSpace};
use gw_core::capture::depth::{self, ViewMap};
use gw_core::capture::normals::{self, NormalSample};
use gw_core::capture::{Capture, DepthReading, Lens, View};
use gw_core::maths::median;
use gw_core::progress::{Cancelled, Span};
use rayon::prelude::*;

use super::{ANCHOR_POINTS, ANCHORS_FILE, CaptureError, NORMAL_VIEWS, SAMPLE_VIEWS, Unread};
use crate::{IoError, is_network_path};

/// The prior file for an image (`a/IMG_1.jpeg` → `<dir>/a/IMG_1.png`, or
/// `<dir>/a/IMG_1.jpeg.png`), relative to `root` with `/` separators. None for
/// an image on another computer (see [`is_network_path`]).
pub(super) fn prior_file(root: &Path, dir: &Path, image: &str) -> Option<String> {
    if is_network_path(image) {
        return None;
    }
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

/// Which priors [`add_priors`] adds (`Default`: none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PriorKinds {
    pub depth: bool,
    pub normals: bool,
}

/// How many views' priors [`add_priors`] dropped as they disagreed with the
/// splats (depth even refit), and those whose file didn't read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PriorsDropped {
    pub depth: usize,
    pub normals: usize,
    pub unread: Unread,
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
    let add = |view: &View, map: &mut ViewMap| {
        let drop = |count: &AtomicUsize| count.fetch_add(1, Ordering::Relaxed);
        let mut unread = Vec::new();
        if kinds.depth {
            match prior_depth(capture, view, &map.lens) {
                Ok(Some(prior)) if !map.add_prior(&prior) => {
                    drop(&depth_dropped);
                }
                Ok(_) => {}
                Err(e) => unread.extend(view.depth.clone().map(|file| (file, e))),
            }
        }
        if kinds.normals {
            match prior_normals(capture, view, &map.lens) {
                Ok(Some(normals)) if !map.add_normals(&normals) => {
                    drop(&normals_dropped);
                }
                Ok(_) => {}
                Err(e) => unread.extend(view.normal.clone().map(|file| (file, e))),
            }
        }
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.set(d as f32 / total as f32)?;
        Ok(unread)
    };
    let failed: Vec<Vec<(String, IoError)>> = jobs
        .par_iter_mut()
        .map(|(view, map)| add(view, map))
        .collect::<Result<_, Cancelled>>()?;
    let mut unread = Unread::default();
    unread.extend(failed.into_iter().flatten());
    Ok(PriorsDropped {
        depth: depth_dropped.into_inner(),
        normals: normals_dropped.into_inner(),
        unread,
    })
}

/// Reads `file` of the dataset at `root` as [`read_prior`] does; one that
/// doesn't is noted in `failed`.
fn read_or_note(
    root: &Path,
    file: &str,
    channels: usize,
    failed: &mut Vec<(String, IoError)>,
) -> Option<PriorImage> {
    read_prior(&root.join(file), channels)
        .map_err(|e| failed.push((file.to_owned(), e)))
        .ok()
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

/// View `i`'s [`anchor_samples`], from its depth prior's file ([`read_or_note`]).
fn read_samples(
    capture: &Capture,
    root: &Path,
    i: usize,
    failed: &mut Vec<(String, IoError)>,
) -> Option<Vec<AnchorSample>> {
    let view = &capture.views[i];
    let depth = read_or_note(root, view.depth.as_deref()?, 1, failed)?;
    Some(anchor_samples(capture, view, &depth))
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
/// prior its anchor. One whose file doesn't read is left without, noted in
/// `unread`.
pub(super) fn anchor_depths(
    capture: &mut Capture,
    root: &Path,
    depth_dir: &Path,
    unread: &mut Unread,
    progress: Span,
) -> Result<(), CaptureError> {
    let sampled = sample_views(&capture.views, SAMPLE_VIEWS, |v| v.depth.is_some());
    if sampled.is_empty() {
        return Ok(());
    }
    // Samples of the sampled views, read in parallel.
    let done = AtomicUsize::new(0);
    let total = sampled.len();
    let capture_ref = &*capture;
    let first = progress.span(0.0, 0.4);
    let read: Vec<_> = sampled
        .par_iter()
        .map(|&i| {
            let mut failed = Vec::new();
            let samples = read_samples(capture_ref, root, i, &mut failed).unwrap_or_default();
            let done = done.fetch_add(1, Ordering::Relaxed) + 1;
            first.set(done as f32 / total as f32)?;
            Ok(((i, samples), failed))
        })
        .collect::<Result<_, Cancelled>>()?;
    let (jobs, failed): (Vec<(usize, Vec<AnchorSample>)>, Vec<_>) = read.into_iter().unzip();
    unread.extend(failed.into_iter().flatten());
    let images: Vec<Vec<AnchorSample>> = jobs.iter().map(|(_, s)| s.clone()).collect();
    let Some((reading, error)) = anchor::choose_reading(&images) else {
        return Ok(());
    };
    capture.priors.depth = Some((reading, error));

    // The dataset's own anchors, if they hold up on the samples.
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

    // Fits for the views the file has no anchor for (all of them without one).
    let all: Vec<usize> = (0..capture.views.len())
        .filter(|&i| capture.views[i].depth.is_some() && capture.views[i].anchor.is_none())
        .collect();
    let total = all.len();
    let done = AtomicUsize::new(0);
    let rest = progress.span(0.4, 1.0);
    let capture_ref = &*capture;
    let fits: Vec<_> = all
        .par_iter()
        .map(|&i| {
            let mut failed = Vec::new();
            let samples = read_samples(capture_ref, root, i, &mut failed);
            let anchor = samples.and_then(|s| anchor::fit(&s, reading));
            let done = done.fetch_add(1, Ordering::Relaxed) + 1;
            rest.set(done as f32 / total as f32)?;
            Ok((i, anchor, failed))
        })
        .collect::<Result<_, Cancelled>>()?;
    for (i, anchor, failed) in fits {
        capture.views[i].anchor = anchor;
        unread.extend(failed);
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

/// Whether the file's anchors fit the samples about as well as the fits
/// made here (median over the sampled views within 1.5 × those + 1 %).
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
            median(&mut e)
        })
        .collect();
    let Some(error) = median(&mut errors) else {
        return false;
    };
    log::info!("capture: depth anchors file {error:.4} vs ours {our_error:.4}");
    error <= our_error * 1.5 + 0.01
}

/// Works out the normal priors' convention from a few views, with normals
/// from their depth priors as references where those are anchored. Files
/// that don't read are noted in `unread`.
pub(super) fn detect_normals(
    capture: &Capture,
    root: &Path,
    unread: &mut Unread,
) -> Option<normals::DetectedConvention> {
    let sampled = sample_views(&capture.views, NORMAL_VIEWS, |v| v.normal.is_some());
    if sampled.is_empty() {
        return None;
    }
    let reading = capture.priors.depth.map(|(r, _)| r);
    let samples = |i: usize, failed: &mut Vec<_>| {
        let view = &capture.views[i];
        let file = view.normal.as_deref().unwrap_or_default();
        let normal = read_or_note(root, file, 3, failed)?;
        let depth = match (&view.depth, view.anchor, reading) {
            (Some(file), Some(anchor), Some(reading)) => {
                read_or_note(root, file, 1, failed).map(|d| (d, anchor, reading))
            }
            _ => None,
        };
        Some(normal_samples(capture, view, &normal, depth.as_ref()))
    };
    let read: Vec<_> = sampled
        .par_iter()
        .map(|&i| {
            let mut failed = Vec::new();
            (samples(i, &mut failed).unwrap_or_default(), failed)
        })
        .collect();
    let (samples, failed): (Vec<Vec<NormalSample>>, Vec<_>) = read.into_iter().unzip();
    unread.extend(failed.into_iter().flatten());
    normals::detect(&samples.concat())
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
