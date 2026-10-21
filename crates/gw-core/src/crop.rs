//! Crop volumes: a box or sphere per layer outside which its splats are
//! treated as hidden everywhere (drawing, picking, selecting, export,
//! collision), until the crop is applied (the cut splats become deleted)
//! or removed. See `docs/design/scene-setup.md`.

use glam::Vec3;

use crate::{Command, Document, SplatState, Trs};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CropShape {
    #[default]
    Box,
    Sphere,
}

impl CropShape {
    pub const ALL: [Self; 2] = [Self::Box, Self::Sphere];

    pub fn label(self) -> &'static str {
        match self {
            Self::Box => "Box",
            Self::Sphere => "Sphere",
        }
    }
}

/// A layer's crop volume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    pub shape: CropShape,
    /// The unit volume (the cube from −1 to 1, or the unit sphere) to layer
    /// space: its scale is the half size. In layer space, so the crop moves
    /// with the layer.
    pub volume: Trs,
    /// Keep the outside instead (cut a hole).
    pub invert: bool,
    /// Turned off, the crop is kept but cuts nothing.
    pub enabled: bool,
}

impl Crop {
    /// A crop of `shape` around the layer-space box `min`..`max`.
    pub fn around(shape: CropShape, min: Vec3, max: Vec3) -> Self {
        let half = ((max - min) * 0.5).max(Vec3::splat(1e-6));
        // A sphere round the box reaches its corners.
        let half = match shape {
            CropShape::Box => half,
            CropShape::Sphere => Vec3::splat(half.length()),
        };
        Self {
            shape,
            volume: Trs {
                translation: (min + max) * 0.5,
                rotation: glam::Quat::IDENTITY,
                scale: half,
            },
            invert: false,
            enabled: true,
        }
    }

    /// Where the layer-space point `local` is in the unit volume.
    pub fn to_unit(&self, local: Vec3) -> Vec3 {
        let v = &self.volume;
        (v.rotation.inverse() * (local - v.translation)) / v.scale
    }

    /// Whether a splat centered at `local` (layer space) is kept.
    pub fn keeps(&self, local: Vec3) -> bool {
        if !self.enabled {
            return true;
        }
        let u = self.to_unit(local);
        let inside = match self.shape {
            CropShape::Box => u.abs().max_element() <= 1.0,
            CropShape::Sphere => u.length_squared() <= 1.0,
        };
        inside != self.invert
    }
}

/// The layer-space box around the bulk of layer `layer`'s splats (or only
/// its selected ones), leaving out far-off floaters (see
/// [`crate::bounds::even_range`]): where a new crop starts.
pub fn fit_box(doc: &Document, layer: usize, selected_only: bool) -> Option<(Vec3, Vec3)> {
    let indices: Vec<usize> = (0..doc.state.len())
        .filter(|&i| {
            doc.layer_of[i] as usize == layer
                && !doc.state[i].is_deleted()
                && (!selected_only || doc.is_selected(i))
        })
        .collect();
    // A strided sample is plenty for percentiles.
    let step = (indices.len() / 200_000).max(1);
    let mut lo = Vec3::ZERO;
    let mut hi = Vec3::ZERO;
    for axis in 0..3 {
        let mut values: Vec<f32> = indices
            .iter()
            .step_by(step)
            .map(|&i| doc.splats.positions[i][axis])
            .filter(|v| v.is_finite())
            .collect();
        let (a, b) = crate::bounds::even_range(&mut values)?;
        lo[axis] = a;
        hi[axis] = b;
    }
    Some((lo, hi))
}

/// Applies a layer's crop: the splats it cuts become deleted, and the crop
/// is removed. Undo brings both back.
pub struct ApplyCrop {
    layer: usize,
    crop: Crop,
    /// The splats it deleted (not deleted before).
    cut: Vec<u32>,
}

impl ApplyCrop {
    /// `None` if layer `layer` has no crop turned on.
    pub fn new(doc: &Document, layer: usize) -> Option<Self> {
        let crop = doc.layers[layer].crop.filter(|c| c.enabled)?;
        let cut = doc
            .layer_indices(layer)
            .into_iter()
            .filter(|&i| !crop.keeps(Vec3::from(doc.splats.positions[i as usize])))
            .collect();
        Some(Self { layer, crop, cut })
    }

    /// How many splats it deletes.
    pub fn count(&self) -> usize {
        self.cut.len()
    }
}

impl Command for ApplyCrop {
    fn name(&self) -> &str {
        "Apply Crop"
    }

    fn apply(&mut self, doc: &mut Document) {
        for &i in &self.cut {
            doc.state[i as usize].set(SplatState::DELETED, true);
        }
        doc.dirty.state.mark_indices(&self.cut);
        doc.layers[self.layer].crop = None;
    }

    fn revert(&mut self, doc: &mut Document) {
        for &i in &self.cut {
            doc.state[i as usize].set(SplatState::DELETED, false);
        }
        doc.dirty.state.mark_indices(&self.cut);
        doc.layers[self.layer].crop = Some(self.crop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SplatCloud;

    fn crop(shape: CropShape) -> Crop {
        Crop {
            shape,
            volume: Trs {
                translation: Vec3::new(1.0, 0.0, 0.0),
                rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_4),
                scale: Vec3::new(2.0, 1.0, 1.0),
            },
            invert: false,
            enabled: true,
        }
    }

    #[test]
    fn a_turned_box_keeps_what_is_inside() {
        let c = crop(CropShape::Box);
        // Along the box's long axis (turned 45°), 1.9 from its center.
        let along = Vec3::new(1.0, 1.0, 0.0).normalize() * 1.9;
        assert!(c.keeps(Vec3::new(1.0, 0.0, 0.0) + along));
        // Not as far across it.
        let across = Vec3::new(-1.0, 1.0, 0.0).normalize() * 1.1;
        assert!(!c.keeps(Vec3::new(1.0, 0.0, 0.0) + across));
        let inverted = Crop { invert: true, ..c };
        assert!(!inverted.keeps(Vec3::new(1.0, 0.0, 0.0)));
        let off = Crop {
            enabled: false,
            ..c
        };
        assert!(off.keeps(Vec3::splat(100.0)));
    }

    #[test]
    fn a_sphere_round_a_box_reaches_its_corners() {
        let c = Crop::around(CropShape::Sphere, Vec3::ZERO, Vec3::new(2.0, 2.0, 2.0));
        assert!(c.keeps(Vec3::new(1.99, 1.99, 1.99)));
        assert!(!c.keeps(Vec3::new(2.8, 2.8, 2.8)));
        let b = Crop::around(CropShape::Box, Vec3::ZERO, Vec3::new(2.0, 2.0, 2.0));
        assert!(b.keeps(Vec3::new(1.99, 0.01, 1.0)));
        assert!(!b.keeps(Vec3::new(2.01, 1.0, 1.0)));
    }

    #[test]
    fn applying_a_crop_deletes_what_it_cuts_and_undoes() {
        let mut cloud = SplatCloud::with_capacity(4, 0);
        for x in [0.0, 1.0, 5.0, 9.0] {
            cloud.positions.push([x, 0.0, 0.0]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        let mut doc = Document::new(cloud, "a");
        doc.state[3].set(SplatState::DELETED, true);
        doc.layers[0].crop = Some(Crop::around(
            CropShape::Box,
            Vec3::splat(-1.0),
            Vec3::splat(2.0),
        ));
        let mut apply = ApplyCrop::new(&doc, 0).unwrap();
        // Splat 2 is cut; 3 was deleted already.
        assert_eq!(apply.count(), 1);
        apply.apply(&mut doc);
        assert!(doc.state[2].is_deleted() && doc.layers[0].crop.is_none());
        apply.revert(&mut doc);
        assert!(!doc.state[2].is_deleted() && doc.state[3].is_deleted());
        assert!(doc.layers[0].crop.is_some());
    }
}
