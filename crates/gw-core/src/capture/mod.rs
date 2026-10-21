//! The capture a splat layer was trained from: COLMAP cameras and sparse
//! points, and optionally per-image depth and normal priors (monocular
//! estimates). Meshing can use it where the splats alone are unsure; see
//! `docs/design/capture-priors.md`.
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
    /// `depth_anchors.json`), checked against ours, or our fit.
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
}

impl Capture {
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
        (checked > 0).then(|| Alignment {
            share: near as f32 / checked as f32,
            checked,
        })
    }
}

/// Up to `max` of layer `layer`'s splat centers (deleted ones left out), evenly
/// strided, in the layer's local space: enough to check a capture's alignment.
pub fn layer_centers(doc: &crate::Document, layer: usize, max: usize) -> Vec<[f32; 3]> {
    let mine = |i: usize| doc.layer_of[i] as usize == layer && !doc.state[i].is_deleted();
    let count = (0..doc.layer_of.len()).filter(|&i| mine(i)).count();
    let stride = count.div_ceil(max.max(1)).max(1);
    (0..doc.layer_of.len())
        .filter(|&i| mine(i))
        .step_by(stride)
        .map(|i| doc.splats.positions[i])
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
