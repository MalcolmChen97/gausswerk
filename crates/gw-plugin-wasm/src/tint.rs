//! The faces of meshes a plugin marks (`app-control.show-face-tint`). A
//! native plugin draws a layer as another scene at each frame
//! ([`EditorContext::draw_mesh_as`]); the host does that in the place of a
//! sandboxed one, which is only called when something happens, with the
//! scenes made anew when the document changes.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use gw_plugin_api::EditorContext;
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::color::srgb_to_linear;
use gw_plugin_api::gw_core::faces::PlacedPrimitive;
use gw_plugin_api::gw_core::mesh::{Material, Mesh, MeshScene, Primitive};
use gw_plugin_api::gw_core::{Document, Faces, Snapshot};

use crate::{Action, Instance};

/// A plugin's tint: its last, whichever call asked for it.
#[derive(Default)]
pub(crate) struct Tint {
    kept: RefCell<Option<Kept>>,
}

struct Kept {
    faces: Faces,
    material: Arc<Material>,
    /// The title of the panel whose call asked for it, which it's shown
    /// with; none shows it until it's set again.
    panel: Option<String>,
    /// The document (its id) it's of.
    document: u64,
    /// The layers as they're drawn, and the revision
    /// ([`crate::host::revision`]) they're of.
    made: Option<(u64, Vec<(usize, MeshScene)>)>,
}

impl Instance {
    /// Takes the tints out of `actions`, asked for by a call of `from`'s: the
    /// last counts.
    pub(crate) fn keep_tint(&self, from: &str, doc: &Document, actions: &mut Vec<Action>) {
        actions.retain_mut(|action| {
            let Action::SetFaceTint(tint) = action else {
                return true;
            };
            let panels = self.panel_titles.borrow();
            *self.tint.kept.borrow_mut() = tint.take().map(|(faces, color)| Kept {
                faces,
                material: Arc::new(material(color)),
                panel: panels.contains(from).then(|| from.to_owned()),
                document: doc.id().0,
                made: None,
            });
            false
        });
    }
}

impl Tint {
    /// Draws the layers with tinted faces so for this frame, unless the
    /// tint is a panel's that isn't among those shown.
    pub(crate) fn show(&self, ctx: &mut EditorContext<'_>, panel_shown: impl Fn(&str) -> bool) {
        let mut slot = self.kept.borrow_mut();
        let Some(kept) = &mut *slot else {
            return;
        };
        let doc = ctx.document();
        if kept.document != doc.id().0 {
            *slot = None;
            return;
        }
        if kept
            .panel
            .as_deref()
            .is_some_and(|title| !panel_shown(title))
        {
            return;
        }
        let revision = crate::host::revision(doc);
        if kept.made.as_ref().is_none_or(|(of, _)| *of != revision) {
            kept.made = Some((revision, scenes(doc, &kept.faces, &kept.material)));
        }
        for (layer, scene) in kept.made.iter().flat_map(|(_, scenes)| scenes) {
            ctx.draw_mesh_as(*layer, scene.clone());
        }
    }
}

/// Unlit, so that it's the same color on every face, from both sides.
fn material(color: Vec3) -> Material {
    let [r, g, b] = color.to_array().map(srgb_to_linear);
    Material {
        name: "Tint".into(),
        base_color: [r, g, b, 1.0],
        double_sided: true,
        unlit: true,
        ..Material::default()
    }
}

/// The layers that have some of `faces`, as drawn with those of `material`:
/// the hidden faces left out, as the app leaves them out of its own.
fn scenes(doc: &Snapshot, faces: &Faces, material: &Arc<Material>) -> Vec<(usize, MeshScene)> {
    let mut tinted: BTreeMap<usize, HashMap<PlacedPrimitive, Vec<u32>>> = BTreeMap::new();
    for placed in doc.placed_primitives() {
        let words = faces.words(doc, &placed);
        if words.iter().any(|&word| word != 0) {
            let layer = tinted.entry(placed.key.layer).or_default();
            layer.insert(placed.key, words);
        }
    }
    let scene = |(layer, tinted): (usize, HashMap<_, _>)| {
        let mut scene = doc.layers()[layer].mesh_scene()?.clone();
        for (node, n) in scene.nodes.iter_mut().enumerate() {
            let Some(mesh) = &n.mesh else {
                continue;
            };
            let parts = |p: &Primitive| {
                let key = PlacedPrimitive {
                    layer,
                    node,
                    primitive: p.id,
                };
                let words = tinted.get(&key).map_or(&[][..], |words: &Vec<u32>| words);
                split(doc, &key, p, words, material)
            };
            let primitives: Vec<Primitive> = mesh.primitives.iter().flat_map(parts).collect();
            let name = mesh.name.clone();
            n.mesh = (!primitives.is_empty()).then(|| Arc::new(Mesh::new(name, primitives)));
        }
        Some((layer, scene))
    };
    tinted.into_iter().filter_map(scene).collect()
}

/// The shown faces of `p`, placed at `key`: those not in `words` as they are,
/// and those in it of `material`.
fn split(
    doc: &Snapshot,
    key: &PlacedPrimitive,
    p: &Primitive,
    words: &[u32],
    material: &Arc<Material>,
) -> Vec<Primitive> {
    let hidden = doc.faces().hidden.get(key);
    if hidden.is_none() && words.is_empty() {
        return vec![p.clone()];
    }
    let part = |tinted: bool| {
        let keep: Vec<bool> = (0..p.triangle_count())
            .map(|t| {
                let named = words.get(t / 32).is_some_and(|w| w >> (t % 32) & 1 != 0);
                named == tinted && !hidden.is_some_and(|bits| bits.contains(t))
            })
            .collect();
        p.subset(&keep)
    };
    let marked = part(true).map(|marked| Primitive {
        material: Arc::clone(material),
        // They'd multiply its color.
        colors: None,
        ..marked
    });
    part(false).into_iter().chain(marked).collect()
}
