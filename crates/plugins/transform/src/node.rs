//! The nodes of a mesh layer, as the Placement section and the gizmo tools
//! move them: a node's transform is relative to its parent, so a move in
//! world space is turned into the local transform that puts it there. And
//! the box that outlines the active node.

use std::cell::Cell;
use std::rc::Rc;

use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::mesh::MeshScene;
use gw_plugin_api::gw_core::{Document, Layer, LayerContent};
use gw_plugin_api::{ActiveObject, ToolContext};
use gw_plugin_kit::overlay;

/// A node of a mesh layer: indices into the document's layers and that
/// layer's nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeRef {
    pub layer: usize,
    pub node: usize,
}

impl NodeRef {
    /// The node's layer, if `doc` still has the node (a mesh layer, not
    /// removed, with that many nodes): an undo can take it away.
    pub fn layer(self, doc: &Document) -> Option<&Layer> {
        let layer = doc.layers().get(self.layer).filter(|l| !l.removed)?;
        let scene = layer.mesh_scene()?;
        (self.node < scene.nodes.len()).then_some(layer)
    }

    /// The active node of `object`, if it's one.
    pub fn active(object: ActiveObject) -> Option<Self> {
        match object {
            ActiveObject::Node { layer, node } => Some(Self { layer, node }),
            _ => None,
        }
    }
}

/// The active node's local transform while a gizmo tool drags it, for the
/// Placement section's fields and outline to follow. `Rc` lets the tool and
/// the section own it together; `Cell` lets either set it through a shared
/// reference, which works for a value that's copied in and out whole (a
/// `Mat4` is `Copy`), with no borrow to check.
pub type Dragged = Rc<Cell<Option<Mat4>>>;

/// The transform from node `node`'s parent (the layer's space for a root
/// node) to the world.
pub fn parent_matrix(layer: &Layer, scene: &MeshScene, node: usize) -> Mat4 {
    let model = layer.transform.matrix();
    match scene.nodes[node].parent {
        Some(parent) => model * scene.resolve()[parent].matrix,
        None => model,
    }
}

/// The transform from node `node` to the world.
pub fn world_matrix(layer: &Layer, scene: &MeshScene, node: usize) -> Mat4 {
    parent_matrix(layer, scene, node) * scene.nodes[node].local
}

/// The world bounds of the meshes of node `node` and the nodes under it,
/// visible or not; `None` if none of them has a mesh.
pub fn subtree_bounds(layer: &Layer, scene: &MeshScene, node: usize) -> Option<(Vec3, Vec3)> {
    let model = layer.transform.matrix();
    let resolved = scene.resolve();
    // Parents come before their children, so one pass from the node on
    // finds everything under it.
    let mut inside = vec![false; scene.nodes.len()];
    let mut bounds: Option<(Vec3, Vec3)> = None;
    for (i, n) in scene.nodes.iter().enumerate().skip(node) {
        inside[i] = i == node || n.parent.is_some_and(|p| inside[p]);
        let (true, Some(mesh)) = (inside[i], &n.mesh) else {
            continue;
        };
        let Some((min, max)) = mesh.bounds() else {
            continue;
        };
        let m = model * resolved[i].matrix;
        for corner in 0..8 {
            let pick = |bit: usize, lo: f32, hi: f32| if corner & bit == 0 { lo } else { hi };
            let p = m.transform_point3(Vec3::new(
                pick(1, min.x, max.x),
                pick(2, min.y, max.y),
                pick(4, min.z, max.z),
            ));
            bounds = Some(bounds.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))));
        }
    }
    bounds
}

/// Where the gizmo sits on the active node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pivot {
    /// The middle of the bounds of what moves, which a node's origin often
    /// isn't (exporters leave many nodes at the scene's).
    #[default]
    Center,
    /// The node's origin: what its file turns and scales it around.
    Origin,
}

impl Pivot {
    /// Its name in the Placement section's saved settings.
    pub fn key(self) -> &'static str {
        match self {
            Self::Center => "center",
            Self::Origin => "origin",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        [Self::Center, Self::Origin]
            .into_iter()
            .find(|p| p.key() == key)
    }
}

/// Where `pivot` is on node `node`, in world space: its origin when no
/// mesh is under it.
pub fn pivot(layer: &Layer, scene: &MeshScene, node: usize, pivot: Pivot) -> Vec3 {
    let origin = world_matrix(layer, scene, node).transform_point3(Vec3::ZERO);
    match pivot {
        Pivot::Center => {
            subtree_bounds(layer, scene, node).map_or(origin, |(lo, hi)| (lo + hi) * 0.5)
        }
        Pivot::Origin => origin,
    }
}

/// `layer` with node `node`'s local transform set to `local`.
pub fn with_local(layer: &Layer, node: usize, local: Mat4) -> Layer {
    let mut scene = layer.mesh_scene().cloned().unwrap_or_default();
    if let Some(n) = scene.nodes.get_mut(node) {
        n.local = local;
    }
    Layer {
        content: LayerContent::Mesh(scene),
        ..layer.clone()
    }
}

/// Node `node`'s local transform once `delta` (in world space) moves it,
/// and the nodes under it with it.
pub fn moved_local(layer: &Layer, scene: &MeshScene, node: usize, delta: Mat4) -> Mat4 {
    let parent = parent_matrix(layer, scene, node);
    parent.inverse() * delta * parent * scene.nodes[node].local
}

/// The box around the active node: the selection's orange.
const OUTLINE: Color32 = Color32::from_rgb(255, 160, 40);

/// Draws the box `bounds` (world space) with `name` over its top.
pub fn draw_box(ctx: &ToolContext<'_>, (lo, hi): (Vec3, Vec3), name: &str) {
    let view = ctx.view();
    let rect = ctx.response().rect;
    let corner = |c: usize| {
        let pick = |bit: usize, a: f32, b: f32| if c & bit == 0 { a } else { b };
        Vec3::new(
            pick(1, lo.x, hi.x),
            pick(2, lo.y, hi.y),
            pick(4, lo.z, hi.z),
        )
    };
    let stroke = Stroke::new(1.5, OUTLINE);
    // The 12 edges: corners that differ in one bit.
    for a in 0..8 {
        for bit in [1, 2, 4] {
            let b = a | bit;
            if a == b {
                continue;
            }
            if let (Some(p), Some(q)) = (
                overlay::to_screen(&view, rect, corner(a)),
                overlay::to_screen(&view, rect, corner(b)),
            ) {
                ctx.painter().line_segment([p, q], stroke);
            }
        }
    }
    let top = (0..8)
        .filter_map(|c| overlay::to_screen(&view, rect, corner(c)))
        .min_by(|a, b| a.y.total_cmp(&b.y));
    if let Some(top) = top {
        overlay::label(ctx.painter(), top - egui::vec2(0.0, 12.0), name);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gw_plugin_api::glam::Quat;
    use gw_plugin_api::gw_core::Trs;
    use gw_plugin_api::gw_core::mesh::{Material, Mesh, MeshNode, Primitive};

    use super::*;

    /// A unit cube's corners as a mesh (no faces needed for bounds).
    fn cube() -> Arc<Mesh> {
        let positions = (0..8)
            .map(|c| [c & 1, (c >> 1) & 1, (c >> 2) & 1].map(|b| b as f32 - 0.5))
            .collect();
        let p = Primitive::new(
            positions,
            None,
            vec![0, 1, 2],
            Arc::new(Material::default()),
        );
        Arc::new(Mesh::new("cube", vec![p]))
    }

    /// A layer moved by 10 along x, with a root turned a quarter around y
    /// and a child 2 along the root's x, holding a cube.
    fn layer() -> Layer {
        let mut root = MeshNode::new("root", None, Mat4::from_rotation_y(90f32.to_radians()));
        root.mesh = None;
        let mut child = MeshNode::new("child", Some(0), Mat4::from_translation(Vec3::X * 2.0));
        child.mesh = Some(cube());
        Layer {
            transform: Trs {
                translation: Vec3::X * 10.0,
                ..Trs::IDENTITY
            },
            content: LayerContent::Mesh(MeshScene {
                nodes: vec![root, child],
            }),
            ..Layer::new("mesh")
        }
    }

    #[test]
    fn the_child_is_where_its_parents_put_it() {
        let layer = layer();
        let scene = layer.mesh_scene().unwrap();
        // The root's quarter turn takes its x to -z.
        let at = world_matrix(&layer, scene, 1).transform_point3(Vec3::ZERO);
        assert!((at - Vec3::new(10.0, 0.0, -2.0)).length() < 1e-5, "{at}");
        let (lo, hi) = subtree_bounds(&layer, scene, 0).unwrap();
        assert!((lo - Vec3::new(9.5, -0.5, -2.5)).length() < 1e-5, "{lo}");
        assert!((hi - Vec3::new(10.5, 0.5, -1.5)).length() < 1e-5, "{hi}");
        assert!(subtree_bounds(&layer, &MeshScene::single(Mesh::new("e", vec![])), 0).is_none());
    }

    #[test]
    fn the_pivot_is_the_middle_of_what_moves_or_the_node_origin() {
        let layer = layer();
        let scene = layer.mesh_scene().unwrap();
        // The root has no mesh of its own: its child's cube is its middle.
        let center = pivot(&layer, scene, 0, Pivot::Center);
        assert!(
            (center - Vec3::new(10.0, 0.0, -2.0)).length() < 1e-5,
            "{center}"
        );
        let origin = pivot(&layer, scene, 0, Pivot::Origin);
        assert!((origin - Vec3::X * 10.0).length() < 1e-5, "{origin}");
        for p in [Pivot::Center, Pivot::Origin] {
            assert_eq!(Pivot::from_key(p.key()), Some(p));
        }
    }

    #[test]
    fn a_world_move_becomes_the_local_transform_that_makes_it() {
        let layer = layer();
        let scene = layer.mesh_scene().unwrap();
        // Up by 3 and a half turn around the child's own center.
        let center = world_matrix(&layer, scene, 1).transform_point3(Vec3::ZERO);
        let delta = Mat4::from_translation(Vec3::Y * 3.0)
            * Mat4::from_rotation_translation(Quat::from_rotation_y(std::f32::consts::PI), center)
            * Mat4::from_translation(-center);
        let local = moved_local(&layer, scene, 1, delta);
        let moved = with_local(&layer, 1, local);
        let moved_scene = moved.mesh_scene().unwrap();
        let after = world_matrix(&moved, moved_scene, 1);
        let expected = delta * world_matrix(&layer, scene, 1);
        assert!(after.abs_diff_eq(expected, 1e-4), "{after} vs {expected}");
        // Only that node changed.
        assert_eq!(moved_scene.nodes[0].local, scene.nodes[0].local);
        assert_eq!(moved.transform, layer.transform);
    }

    #[test]
    fn a_node_that_is_gone_is_not_found() {
        let mut doc = Document::with_layer(layer());
        let picked = NodeRef { layer: 0, node: 1 };
        assert!(picked.layer(&doc).is_some());
        assert!(NodeRef { node: 2, ..picked }.layer(&doc).is_none());
        assert!(NodeRef { layer: 1, ..picked }.layer(&doc).is_none());
        doc.layer_mut(0).removed = true;
        assert!(picked.layer(&doc).is_none());
    }
}
