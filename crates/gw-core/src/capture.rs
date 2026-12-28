//! The capture a splat layer was trained from: COLMAP cameras and sparse
//! points, and optionally per-image depth and normal priors (monocular
//! estimates). Meshing can use it where the splats alone are unsure.
//!
//! A capture lives in the frame the layer's splats were trained in, i.e. the
//! layer's local space: the layer's transform applies to it as to its splats.
//! Pixels aren't kept in memory: views name their prior files, which are read
//! when needed (`gw_io::capture`).

pub mod anchor;
pub mod depth;
pub mod lens;
pub mod normals;
pub mod prior;

use std::collections::HashSet;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use glam::{DQuat, DVec3, Vec3};

pub use self::anchor::{DepthAnchor, DepthReading};
pub use self::lens::{Distortion, Lens, LensModel};
pub use self::normals::{DetectedConvention, NormalConvention};

/// A camera's placement: world (capture) space to camera space, as COLMAP
/// stores it (`p_camera = rotation · p_world + translation`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub rotation: DQuat,
    pub translation: DVec3,
}

impl Pose {
    pub fn to_camera(&self, p: DVec3) -> DVec3 {
        self.rotation * p + self.translation
    }

    /// The camera's center in world space.
    pub fn center(&self) -> DVec3 {
        -(self.rotation.inverse() * self.translation)
    }

    /// A camera-space direction in world space.
    pub fn to_world_direction(&self, v: DVec3) -> DVec3 {
        self.rotation.inverse() * v
    }
}

/// Uniform scale, then rotation, then translation: the transforms a capture
/// can be moved by and stay a capture (lenses can't absorb a stretch, and a
/// mirror would make the cameras left-handed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Similarity {
    pub scale: f64,
    pub rotation: DQuat,
    pub translation: DVec3,
}

impl Default for Similarity {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Similarity {
    pub const IDENTITY: Self = Self {
        scale: 1.0,
        rotation: DQuat::IDENTITY,
        translation: DVec3::ZERO,
    };

    /// This, then `next`.
    pub fn then(&self, next: &Self) -> Self {
        Self {
            scale: next.scale * self.scale,
            rotation: (next.rotation * self.rotation).normalize(),
            translation: next.point(self.translation),
        }
    }

    pub fn inverse(&self) -> Self {
        let rotation = self.rotation.inverse();
        Self {
            scale: 1.0 / self.scale,
            rotation,
            translation: -(rotation * self.translation) / self.scale,
        }
    }

    /// Within `angle` radians, a factor `1 ± scale` and `distance` of `other`.
    pub fn abs_diff_eq(&self, other: &Self, angle: f64, scale: f64, distance: f64) -> bool {
        self.rotation.angle_between(other.rotation) <= angle
            && (self.scale / other.scale - 1.0).abs() <= scale
            && self.translation.distance(other.translation) <= distance
    }

    /// `trs` as a similarity, or `None` if it scales the axes differently
    /// (by more than 0.1 %) or mirrors.
    pub fn from_trs(trs: &crate::transform::Trs) -> Option<Self> {
        let s = trs.scale.as_dvec3();
        let mean = s.element_sum() / 3.0;
        let uniform = s.min_element() > 0.0 && (s.max_element() - s.min_element()) <= 1e-3 * mean;
        (uniform && trs.is_valid()).then(|| Self {
            scale: mean,
            rotation: trs.rotation.as_dquat().normalize(),
            translation: trs.translation.as_dvec3(),
        })
    }

    pub fn point(&self, p: DVec3) -> DVec3 {
        self.rotation * (p * self.scale) + self.translation
    }

    /// A camera's pose after moving the world: the camera moves with it, and
    /// camera-space distances scale too, so depth priors scale by
    /// [`Self::scale`].
    pub fn pose(&self, pose: Pose) -> Pose {
        // For p' = s·R·p + t: s·(R_c·p + t_c) = R_c·Rᵀ·p' − R_c·Rᵀ·t + s·t_c.
        let rotation = (pose.rotation * self.rotation.inverse()).normalize();
        Pose {
            rotation,
            translation: pose.translation * self.scale - rotation * self.translation,
        }
    }
}

/// One registered image.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// The image's name as COLMAP has it (a path under the images folder).
    pub name: String,
    /// Index into [`Capture::lenses`].
    pub lens: usize,
    pub pose: Pose,
    /// The sparse points seen in this image, as indices into
    /// [`Capture::points`].
    pub observed: Vec<u32>,
    /// The depth prior's file, relative to [`Capture::root`].
    pub depth: Option<String>,
    /// The normal prior's file, relative to [`Capture::root`].
    pub normal: Option<String>,
    /// Maps the depth prior's values to depth.
    pub anchor: Option<DepthAnchor>,
}

/// COLMAP's sparse reconstruction, structure of arrays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SparsePoints {
    pub positions: Vec<Vec3>,
    pub colors: Vec<[u8; 3]>,
    /// Mean reprojection error in pixels.
    pub errors: Vec<f32>,
    /// How many images see each point.
    pub tracks: Vec<u32>,
}

impl SparsePoints {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// Seen by at least 3 images within 2 px: points worth trusting.
    pub fn is_reliable(&self, i: usize) -> bool {
        self.tracks[i] >= 3 && self.errors[i] <= 2.0
    }
}

/// What's known about a capture's priors.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Priors {
    /// How the depth priors read, and the median relative error of the
    /// images' anchors with it.
    pub depth: Option<(DepthReading, f32)>,
    /// Where the anchors came from: the dataset's own file (LichtFeld's
    /// `depth_anchors.json`), checked against a fit, or the fit itself.
    pub anchors_from_file: bool,
    pub normals: Option<DetectedConvention>,
}

/// A COLMAP capture.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capture {
    /// The dataset's folder, which [`View::depth`] and [`View::normal`] are
    /// relative to.
    pub root: String,
    pub lenses: Vec<Lens>,
    pub views: Vec<View>,
    pub points: SparsePoints,
    pub priors: Priors,
    /// How well the capture lines up with the layer's splats, if checked
    /// ([`Capture::alignment`] of [`layer_centers`]).
    pub alignment: Option<Alignment>,
    /// Where the dataset's own (COLMAP) space sits in the layer's: views,
    /// points and anchors are held already moved by it ([`Capture::moved`]).
    /// Not the identity when the splats were turned or rescaled after
    /// training, e.g. by a trainer converting Y-up to Z-up.
    pub frame: Similarity,
}

impl Capture {
    /// The capture moved by `delta` (in layer space): poses, points and
    /// depth anchors follow, and [`Capture::frame`] takes it in. Its
    /// alignment needs checking again.
    pub fn moved(&self, delta: &Similarity) -> Capture {
        let s = delta.scale;
        let mut out = self.clone();
        for p in &mut out.points.positions {
            *p = delta.point(p.as_dvec3()).as_vec3();
        }
        for view in &mut out.views {
            view.pose = delta.pose(view.pose);
            // Camera-space distances scale with the world; a disparity
            // (1 / depth) the other way.
            if let Some(a) = &mut view.anchor {
                let factor = match a.space {
                    anchor::PriorSpace::Depth => s,
                    anchor::PriorSpace::Disparity => 1.0 / s,
                } as f32;
                a.scale *= factor;
                a.shift *= factor;
            }
        }
        out.frame = self.frame.then(delta);
        out.alignment = None;
        out
    }

    /// The rotation from the dataset's own world space to a view's camera
    /// space, which world-space normal priors are decoded with.
    pub fn dataset_camera_from_world(&self, view: &View) -> DQuat {
        // The pose was moved: R' = R · F⁻¹, so R = R' · F.
        (view.pose.rotation * self.frame.rotation).normalize()
    }

    pub fn lens(&self, view: &View) -> &Lens {
        &self.lenses[view.lens]
    }

    pub fn views_with_depth(&self) -> usize {
        self.views.iter().filter(|v| v.depth.is_some()).count()
    }

    pub fn views_with_normals(&self) -> usize {
        self.views.iter().filter(|v| v.normal.is_some()).count()
    }

    pub fn anchored_views(&self) -> usize {
        self.views.iter().filter(|v| v.anchor.is_some()).count()
    }

    /// Whether the capture lines up with splats at these (layer-space)
    /// centers: the share of reliable sparse points with a splat center
    /// nearby, within 1/200 of the points' robust radius, of the points in
    /// the region the splats cover (so a layer cropped to part of the
    /// capture still scores by its part). Trained splats cover what COLMAP
    /// reconstructed, so a well-aligned capture scores near 1; a different
    /// frame (a trainer that recentred or rescaled the scene) scores near 0.
    /// `None` without points or splats.
    pub fn alignment(&self, splat_centers: &[[f32; 3]]) -> Option<Alignment> {
        let reliable: Vec<Vec3> = (0..self.points.len())
            .filter(|&i| self.points.is_reliable(i))
            .map(|i| self.points.positions[i])
            .collect();
        let as_arrays: Vec<[f32; 3]> = reliable.iter().map(|p| p.to_array()).collect();
        let (_, radius) = crate::bounds::robust_bounds(&as_arrays)?;
        if splat_centers.is_empty() {
            return None;
        }
        let cell = radius / 200.0;
        let key = |p: Vec3| (p / cell).floor().as_ivec3();
        // A few million splats are plenty to mark the occupied cells.
        let stride = (splat_centers.len() / 4_000_000).max(1);
        let occupied: HashSet<glam::IVec3> = splat_centers
            .iter()
            .step_by(stride)
            .map(|&p| Vec3::from(p))
            .filter(|p| p.is_finite())
            .map(key)
            .collect();
        // Where the splats are at all, on a 4× coarser grid: a layer cropped
        // to part of the capture (a garden without the neighbourhood) has no
        // splats near the points elsewhere, which says nothing about how
        // well it lines up.
        let coarse = |c: glam::IVec3| c.div_euclid(glam::IVec3::splat(4));
        let region: HashSet<glam::IVec3> = occupied.iter().map(|&c| coarse(c)).collect();
        let near_any = |set: &HashSet<glam::IVec3>, c: glam::IVec3| {
            (-1..=1).any(|z| {
                (-1..=1).any(|y| (-1..=1).any(|x| set.contains(&(c + glam::ivec3(x, y, z)))))
            })
        };
        let step = (reliable.len() / 20_000).max(1);
        let (mut checked, mut near) = (0usize, 0usize);
        for &p in reliable.iter().step_by(step) {
            let c = key(p);
            if !near_any(&region, coarse(c)) {
                continue;
            }
            checked += 1;
            near += near_any(&occupied, c) as usize;
        }
        // Hardly any points where the splats are: they're elsewhere, not
        // cropped, so all the points count.
        let sampled = reliable.len().div_ceil(step);
        let checked = if checked * 20 < sampled {
            sampled
        } else {
            checked
        };
        (checked > 0).then_some(Alignment {
            share: near as f32 / checked as f32,
            checked,
        })
    }
}

/// Up to `max` of layer `layer`'s splat centers (deleted ones left out), evenly
/// strided, in the layer's local space: enough to check a capture's alignment.
pub fn layer_centers(doc: &crate::Document, layer: usize, max: usize) -> Vec<[f32; 3]> {
    let mine = |i: usize| doc.layer_of()[i] as usize == layer && !doc.states()[i].is_deleted();
    let count = (0..doc.layer_of().len()).filter(|&i| mine(i)).count();
    let stride = count.div_ceil(max.max(1)).max(1);
    (0..doc.layer_of().len())
        .filter(|&i| mine(i))
        .step_by(stride)
        .map(|i| doc.splats().positions[i])
        .collect()
}

/// The result of [`Capture::alignment`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Alignment {
    /// Share of the checked sparse points with splats near them.
    pub share: f32,
    pub checked: usize,
}

impl Alignment {
    /// Most points sit on splats.
    pub fn is_good(&self) -> bool {
        self.share >= 0.6
    }
}

/// A capture a project names that wasn't read when it opened: its folder
/// moved or is on another computer, or the app runs on the web, which can't
/// open a folder by its path. Kept
/// ([`crate::Layer::lost_capture`]), so that saving the project doesn't
/// forget it.
#[derive(Clone, Debug, PartialEq)]
pub struct LostCapture {
    /// [`Capture::root`]
    pub root: String,
    /// [`Capture::frame`]
    pub frame: Similarity,
}

/// A capture attached to a layer ([`crate::Layer::capture`]). Layers are
/// cloned and compared a lot (every edit's undo keeps copies), and a capture
/// holds millions of points, so it's shared behind an `Arc` and compared by
/// identity: two layers hold "the same" capture only if it's the very same
/// one.
#[derive(Clone)]
pub struct CaptureRef(pub Arc<Capture>);

impl CaptureRef {
    pub fn new(capture: Capture) -> Self {
        Self(Arc::new(capture))
    }
}

impl PartialEq for CaptureRef {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

// Printing millions of points in a layer's debug output helps nobody.
impl fmt::Debug for CaptureRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Capture({}, {} views)", self.root, self.views.len())
    }
}

/// `Deref` lets `capture_ref.views` reach the `Capture` inside, like
/// `Arc` itself does.
impl Deref for CaptureRef {
    type Target = Capture;

    fn deref(&self) -> &Capture {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pose_center_maps_to_the_camera_origin() {
        let pose = Pose {
            rotation: DQuat::from_rotation_y(0.7) * DQuat::from_rotation_x(-0.3),
            translation: DVec3::new(1.0, -2.0, 0.5),
        };
        assert!(pose.to_camera(pose.center()).length() < 1e-12);
    }

    #[test]
    fn similarities_move_cameras_with_the_world() {
        use crate::transform::Trs;
        let trs = Trs {
            translation: glam::Vec3::new(3.0, -1.0, 0.5),
            rotation: glam::Quat::from_rotation_z(0.4) * glam::Quat::from_rotation_x(1.1),
            scale: glam::Vec3::splat(2.5),
        };
        let sim = Similarity::from_trs(&trs).unwrap();
        let pose = Pose {
            rotation: DQuat::from_rotation_y(0.7) * DQuat::from_rotation_x(-0.3),
            translation: DVec3::new(1.0, -2.0, 0.5),
        };
        let moved = sim.pose(pose);
        assert!((moved.center() - sim.point(pose.center())).length() < 1e-5);
        let p = DVec3::new(0.3, 4.0, -2.0);
        let (before, after) = (pose.to_camera(p), moved.to_camera(sim.point(p)));
        assert!(
            (after - before * 2.5).length() < 1e-5,
            "{after} vs {before}"
        );

        let stretched = Trs {
            scale: glam::Vec3::new(1.0, 1.0, 1.2),
            ..trs
        };
        assert!(Similarity::from_trs(&stretched).is_none());
        let mirrored = Trs {
            scale: glam::Vec3::new(-1.0, 1.0, 1.0),
            ..trs
        };
        assert!(Similarity::from_trs(&mirrored).is_none());

        let back = sim.then(&sim.inverse());
        assert!(back.abs_diff_eq(&Similarity::IDENTITY, 1e-9, 1e-9, 1e-9));
        let twice = sim.then(&sim);
        assert!((twice.point(p) - sim.point(sim.point(p))).length() < 1e-9);
    }

    #[test]
    fn moved_captures_keep_their_depth_priors_right() {
        let anchor = |space| DepthAnchor {
            space,
            scale: 2.0,
            shift: 0.5,
            error: 0.0,
            samples: 10,
        };
        let pose = Pose {
            rotation: DQuat::from_rotation_y(0.4),
            translation: DVec3::new(0.0, 0.0, 3.0),
        };
        let view = |space| View {
            name: String::new(),
            lens: 0,
            pose,
            observed: vec![],
            depth: None,
            normal: None,
            anchor: Some(anchor(space)),
        };
        let capture = Capture {
            views: vec![
                view(anchor::PriorSpace::Depth),
                view(anchor::PriorSpace::Disparity),
            ],
            ..Default::default()
        };
        let delta = Similarity {
            scale: 3.0,
            rotation: DQuat::from_rotation_x(1.0),
            translation: DVec3::X,
        };
        let moved = capture.moved(&delta);
        for (a, b) in moved.views.iter().zip(&capture.views) {
            let (a, b) = (a.anchor.unwrap(), b.anchor.unwrap());
            assert!((a.depth(0.3).unwrap() - 3.0 * b.depth(0.3).unwrap()).abs() < 1e-4);
        }
        assert_eq!(moved.frame, delta);
        let r = moved.dataset_camera_from_world(&moved.views[0]);
        assert!(r.abs_diff_eq(pose.rotation, 1e-9));
    }

    #[test]
    fn alignment_tells_matching_frames_from_shifted_ones() {
        let positions: Vec<Vec3> = (0..5000)
            .map(|i| {
                let f = |k: f32| (i as f32 * k).fract();
                Vec3::new(f(0.618) * 10.0, f(0.414) * 10.0, 0.0)
            })
            .collect();
        let n = positions.len();
        let capture = Capture {
            points: SparsePoints {
                positions: positions.clone(),
                colors: vec![[0; 3]; n],
                errors: vec![0.5; n],
                tracks: vec![5; n],
            },
            ..Default::default()
        };
        let splats: Vec<[f32; 3]> = positions.iter().map(|p| p.to_array()).collect();
        assert!(capture.alignment(&splats).unwrap().share > 0.99);
        // Cropped to a third of the capture: the points elsewhere don't count.
        let cropped: Vec<[f32; 3]> = splats.iter().copied().filter(|p| p[0] < 3.3).collect();
        // (The points just past its edge still count.)
        assert!(capture.alignment(&cropped).unwrap().share > 0.85);
        // A different scale, overlapping the points: few lie on splats.
        let scaled: Vec<[f32; 3]> = positions.iter().map(|p| (*p * 0.7).to_array()).collect();
        assert!(capture.alignment(&scaled).unwrap().share < 0.2);
        let shifted: Vec<[f32; 3]> = positions
            .iter()
            .map(|p| (*p * 0.5 + Vec3::new(30.0, 0.0, 0.0)).to_array())
            .collect();
        assert!(capture.alignment(&shifted).unwrap().share < 0.01);
    }
}
