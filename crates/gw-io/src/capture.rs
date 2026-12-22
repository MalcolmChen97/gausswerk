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
pub(crate) mod tests {
    use glam::{DQuat, DVec2, DVec3, Vec3};
    use gw_core::capture::anchor::{Distance, PriorSpace};
    use gw_core::capture::depth::ViewMap;
    use gw_core::capture::{
        DepthReading, Distortion, Lens, LensModel, NormalConvention, Pose, SparsePoints, View,
    };

    use super::*;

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
        let capture = read_capture(&dir, progress.span(0.0, 1.0)).unwrap().0;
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

    /// Priors that don't read are named, once each, and their views do
    /// without: those looked at when the capture is read, and the rest when
    /// they're added to maps.
    #[test]
    fn priors_that_dont_read_are_named() {
        let dir = std::env::temp_dir().join(format!("gw_capture_unread_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_dataset(&dir);
        std::fs::write(dir.join("depth/img_03.png"), "not a picture").unwrap();
        let progress = gw_core::progress::Progress::default();
        let (capture, unread) = read_capture(&dir, progress.span(0.0, 1.0)).unwrap();
        assert_eq!(
            unread.headline(),
            "1 depth or normal map didn't read: its view goes without."
        );
        assert!(unread.details().contains("img_03.png: "), "{unread:?}");
        assert_eq!(unread.details().lines().count(), 1);
        assert_eq!(capture.anchored_views(), 11);

        // Broken since.
        std::fs::write(dir.join("normals/img_05.png"), "not a picture").unwrap();
        std::fs::remove_file(dir.join("depth/img_07.png")).unwrap();
        let mut maps: Vec<Option<ViewMap>> = capture
            .views
            .iter()
            .map(|view| {
                let lens = capture.lens(view).scaled(16, 12);
                let depth = vec![f32::NAN; 16 * 12];
                Some(ViewMap::from_depth(view.pose, lens, depth))
            })
            .collect();
        let kinds = PriorKinds {
            depth: true,
            normals: true,
        };
        let dropped = add_priors(&capture, &mut maps, kinds, progress.span(0.0, 1.0)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(dropped.unread.len(), 2, "{dropped:?}");
        let details = dropped.unread.details();
        assert!(details.contains("img_05.png") && details.contains("img_07.png"));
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

        let before = read_capture(&dir, progress.span(0.0, 1.0)).unwrap().0;
        let after = read_capture(&out, progress.span(0.0, 1.0)).unwrap().0;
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
        let capture = read_capture(Path::new(&dir), progress.span(0.0, 1.0))
            .unwrap()
            .0;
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
        let before = read_capture(Path::new(&dir), progress.span(0.0, 1.0))
            .unwrap()
            .0;
        let after = read_capture(Path::new(&out), progress.span(0.0, 1.0))
            .unwrap()
            .0;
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
