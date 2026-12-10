//! The sphere around the bulk of the scene, or of a layer: what the view
//! frames, pivots turn about and the sun's shadows cover.

use glam::Vec3;
use gw_core::Document;

/// A sphere (center, radius) around the bulk of the splats and the visible
/// meshes, of one layer or of all shown layers: for framing and pivots.
pub(super) fn scene_sphere(doc: &Document, layer: Option<usize>) -> Option<(Vec3, f32)> {
    let splats = gw_core::bounds::robust_bounds(&sample_world_positions(doc, layer));
    let meshes = doc.mesh_bounds(layer);
    match (splats, meshes) {
        (Some(sphere), None) => Some(sphere),
        (None, Some((lo, hi))) => Some(((lo + hi) * 0.5, ((hi - lo) * 0.5).length().max(1e-3))),
        (Some((center, radius)), Some((lo, hi))) => {
            let (lo, hi) = (lo.min(center - radius), hi.max(center + radius));
            Some(((lo + hi) * 0.5, ((hi - lo) * 0.5).length()))
        }
        (None, None) => None,
    }
}

/// Up to ~100k splat positions in world space (of one layer, or all visible
/// layers), for framing and pivots: a sample is plenty for robust bounds.
pub(super) fn sample_world_positions(doc: &Document, layer: Option<usize>) -> Vec<[f32; 3]> {
    let matrices: Vec<_> = (0..doc.layers().len())
        .map(|l| doc.layer_matrix(l))
        .collect();
    let n = doc.splats().len();
    let step = (n / 100_000).max(1);
    (0..n)
        .step_by(step)
        .filter(|&i| {
            let l = doc.layer_of()[i] as usize;
            !doc.states()[i].is_deleted()
                && doc.is_kept(i)
                && match layer {
                    Some(only) => l == only,
                    None => doc.layers()[l].is_shown(),
                }
        })
        .map(|i| {
            let m = &matrices[doc.layer_of()[i] as usize];
            m.transform_point3(doc.splats().positions[i].into()).into()
        })
        .collect()
}
