//! What Move, Rotate and Scale move when nothing is selected and the active
//! object is a mesh node or a crop volume. Each keeps a transform of its
//! own in its layer (a node's relative to its parent, a volume's in its
//! layer's space), so a move in world space is turned into the transform
//! that puts it there.

use gw_plugin_api::ActiveObject;
use gw_plugin_api::glam::{Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::crop::Crop;
use gw_plugin_api::gw_core::{Document, Edit, Layer, LayerChange, Trs};

use crate::TransformKind;
use crate::node::{self, NodeRef, Pivot};

/// The smallest half size a crop volume is scaled down to.
const MIN_HALF: f32 = 1e-4;

/// An active object with a transform of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Object {
    Node(NodeRef),
    Volume { layer: usize, volume: usize },
}

impl Object {
    /// `object`, if it's a node or a crop volume that `doc` still has (an
    /// undo can take it away).
    pub(crate) fn active(object: ActiveObject, doc: &Document) -> Option<Self> {
        match object {
            ActiveObject::Node { layer, node } => {
                let node = NodeRef { layer, node };
                node.layer(doc).map(|_| Self::Node(node))
            }
            ActiveObject::CropVolume { layer, volume } => doc
                .layers()
                .get(layer)
                .filter(|l| !l.removed)?
                .crop
                .as_ref()
                .filter(|c| volume < c.volumes.len())
                .map(|_| Self::Volume { layer, volume }),
            _ => None,
        }
    }

    /// The layer that holds it.
    pub(crate) fn layer(self) -> usize {
        match self {
            Self::Node(n) => n.layer,
            Self::Volume { layer, .. } => layer,
        }
    }

    /// Where the gizmo sits on it, and how it's turned, in world space; a
    /// node's at `pivot`.
    pub(crate) fn frame(self, doc: &Document, pivot: Pivot) -> (Vec3, Quat) {
        let layer = &doc.layers()[self.layer()];
        match self {
            Self::Node(n) => {
                let Some(scene) = layer.mesh_scene() else {
                    return (Vec3::ZERO, Quat::IDENTITY);
                };
                let world = node::world_matrix(layer, scene, n.node);
                let (_, rotation, _) = world.to_scale_rotation_translation();
                (node::pivot(layer, scene, n.node, pivot), rotation)
            }
            Self::Volume { volume, .. } => {
                let Some(v) = layer.crop.as_ref().and_then(|c| c.volumes.get(volume)) else {
                    return (Vec3::ZERO, Quat::IDENTITY);
                };
                let v = v.volume;
                let placed = layer.transform;
                let center = placed.matrix().transform_point3(v.translation);
                (center, (placed.rotation * v.rotation).normalize())
            }
        }
    }

    /// Its layer once `delta` (in world space) moves it.
    pub(crate) fn moved(self, doc: &Document, delta: Mat4) -> Layer {
        let layer = &doc.layers()[self.layer()];
        match self {
            Self::Node(n) => {
                let Some(scene) = layer.mesh_scene() else {
                    return layer.clone();
                };
                node::with_local(
                    layer,
                    n.node,
                    node::moved_local(layer, scene, n.node, delta),
                )
            }
            Self::Volume { volume, .. } => Layer {
                crop: Some(moved_volume(layer, volume, delta)),
                ..layer.clone()
            },
        }
    }

    /// The edit that moves it by `delta` (in world space).
    pub(crate) fn edit(self, doc: &Document, delta: Mat4) -> Edit {
        let layer = &doc.layers()[self.layer()];
        let change = match self {
            Self::Node(n) => {
                let local = layer.mesh_scene().map_or(Mat4::IDENTITY, |scene| {
                    node::moved_local(layer, scene, n.node, delta)
                });
                LayerChange::NodeTransform {
                    node: n.node,
                    local,
                }
            }
            Self::Volume { volume, .. } => {
                LayerChange::Crop(Some(moved_volume(layer, volume, delta)))
            }
        };
        Edit::ChangeLayer {
            layer: self.layer(),
            change,
        }
    }

    /// The undo label of a gizmo's edit of it.
    pub(crate) fn edit_name(self, kind: TransformKind) -> String {
        let verb = match kind {
            TransformKind::Move => "Move",
            TransformKind::Rotate => "Rotate",
            TransformKind::Scale => "Scale",
        };
        let what = match self {
            Self::Node(_) => "Node",
            Self::Volume { .. } => "Crop Volume",
        };
        format!("{verb} {what}")
    }
}

/// `layer`'s crop with volume `volume` moved by `delta` (in world space).
fn moved_volume(layer: &Layer, volume: usize, delta: Mat4) -> Crop {
    let mut crop = layer.crop.clone().unwrap_or(Crop {
        volumes: Vec::new(),
    });
    if let Some(v) = crop.volumes.get_mut(volume) {
        let placed = layer.transform.matrix();
        let local = placed.inverse() * delta * placed * v.volume.matrix();
        let trs = Trs::from_matrix(local);
        v.volume = Trs {
            rotation: trs.rotation.normalize(),
            scale: trs.scale.abs().max(Vec3::splat(MIN_HALF)),
            ..trs
        };
    }
    crop
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::gw_core::SplatCloud;
    use gw_plugin_api::gw_core::crop::{CropShape, CropVolume};

    use super::*;

    fn doc_with_volume() -> Document {
        let mut doc = Document::new(SplatCloud::default(), "layer");
        let layer = doc.layer_mut(0);
        layer.transform.translation = Vec3::new(10.0, 0.0, 0.0);
        layer.crop = Some(Crop {
            volumes: vec![CropVolume::around(
                CropShape::Box,
                Vec3::splat(-1.0),
                Vec3::splat(1.0),
            )],
        });
        doc
    }

    /// A volume sits where its layer places it, and a world move moves it
    /// by as much in the layer's space.
    #[test]
    fn a_crop_volume_moves_in_its_layers_space() {
        let doc = doc_with_volume();
        let object = Object::active(
            ActiveObject::CropVolume {
                layer: 0,
                volume: 0,
            },
            &doc,
        )
        .expect("a volume");
        let (center, _) = object.frame(&doc, Pivot::Center);
        assert!(center.abs_diff_eq(Vec3::new(10.0, 0.0, 0.0), 1e-5));
        let delta = Mat4::from_translation(Vec3::Y);
        let moved = object.moved(&doc, delta);
        let v = moved.crop.expect("a crop").volumes[0].volume;
        assert!(v.translation.abs_diff_eq(Vec3::Y, 1e-5));
        assert!(v.scale.abs_diff_eq(Vec3::ONE, 1e-5));
        assert!(
            Object::active(
                ActiveObject::CropVolume {
                    layer: 0,
                    volume: 1
                },
                &doc
            )
            .is_none()
        );
    }
}
