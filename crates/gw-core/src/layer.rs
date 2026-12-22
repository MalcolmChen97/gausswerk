//! Layers: groups of splats (or a mesh scene) with their own transform,
//! visibility and color adjustment, plus copying splats out of the document
//! and merging layers.

use glam::{Mat3, Mat4, Vec3};

use crate::capture::{CaptureRef, LostCapture};
use crate::crop::Crop;
use crate::encoding::{SH_C0, logit, sigmoid};
use crate::mesh::{FlatMesh, MeshNode, MeshScene, PlacedSplats};
use crate::plugin_data::PluginData;
use crate::transform::transform_splats;
use crate::{AddedLayer, Command, Document, SplatCloud, SplatState, SplatsMut, Trs};

/// A per-layer color adjustment. Hue, saturation and brightness are all
/// linear in RGB, so the whole adjustment is a 3×3 matrix ([`ColorAdjust::matrix`])
/// that can be baked into SH coefficients exactly, view-dependent color included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorAdjust {
    /// Rotation around the gray axis, in degrees.
    pub hue_deg: f32,
    /// 0 = grayscale, 1 = unchanged.
    pub saturation: f32,
    /// Color multiplier.
    pub brightness: f32,
    /// Opacity multiplier.
    pub opacity: f32,
}

impl ColorAdjust {
    pub const IDENTITY: Self = Self {
        hue_deg: 0.0,
        saturation: 1.0,
        brightness: 1.0,
        opacity: 1.0,
    };

    /// The adjustment as a matrix applied to linear RGB:
    /// brightness × saturation × hue rotation.
    pub fn matrix(&self) -> Mat3 {
        // Rodrigues rotation about the gray axis keeps grays gray.
        let u = Vec3::ONE.normalize();
        let (s, c) = self.hue_deg.to_radians().sin_cos();
        let cross = Mat3::from_cols(
            Vec3::new(0.0, u.z, -u.y),
            Vec3::new(-u.z, 0.0, u.x),
            Vec3::new(u.y, -u.x, 0.0),
        );
        let outer = Mat3::from_cols(u * u.x, u * u.y, u * u.z);
        let hue = Mat3::IDENTITY * c + outer * (1.0 - c) + cross * s;
        // Mixing towards luminance (Rec. 709 weights) also keeps grays gray.
        let luma = Vec3::new(0.2126, 0.7152, 0.0722);
        let to_luma = Mat3::from_cols(
            Vec3::splat(luma.x),
            Vec3::splat(luma.y),
            Vec3::splat(luma.z),
        );
        let saturation = Mat3::IDENTITY * self.saturation + to_luma * (1.0 - self.saturation);
        saturation * hue * self.brightness
    }
}

impl Default for ColorAdjust {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// How a layer takes part in contact shadows: soft shadows from the sky
/// between meshes and splats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContactShadowSettings {
    /// Blocks the sky for other layers (and itself).
    pub casts: bool,
    /// Gets darker where something blocks its sky.
    pub receives: bool,
    /// Splat layers: captured together with what's around them, so how they
    /// shade each other is in their colors already and isn't added again.
    /// Turned off, the layer counts as added to the capture (like a mesh):
    /// it shades captured splats, and is shaded by everything.
    pub captured: bool,
}

impl Default for ContactShadowSettings {
    fn default() -> Self {
        Self {
            casts: true,
            receives: true,
            captured: true,
        }
    }
}

/// What a layer holds.
#[derive(Clone, Debug, PartialEq)]
pub enum LayerContent {
    /// The splats in [`Snapshot::splats`](crate::Snapshot::splats) whose
    /// [`Snapshot::layer_of`](crate::Snapshot::layer_of) entry points at this
    /// layer.
    Splats,
    /// A mesh scene; the layer has no splats.
    Mesh(MeshScene),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub name: String,
    /// Local-to-world transform of the layer's splats or meshes.
    pub transform: Trs,
    pub visible: bool,
    pub adjust: ColorAdjust,
    pub contact_shadows: ContactShadowSettings,
    /// Splat layers: follow the scene's lights when splats are relit
    /// (the Scene's Relight). Off for layers that aren't lit surfaces, like a sky.
    pub relit: bool,
    /// Splat layers: how bright the light was when the splats were captured,
    /// relative to the environment map (above 0), which relighting divides
    /// out. The layer's rather than the scene's, as scans taken at different
    /// times lie side by side in one.
    pub captured_light: f32,
    /// Splat layers: the scene's light is in their colors already (Splats
    /// from Mesh, Bake Lighting), so they're shown as they are, without the
    /// exposure and contact shadows that would light them a second time.
    pub light_baked: bool,
    /// Splat layers: the capture (COLMAP cameras, priors) the splats were
    /// trained from, in the layer's local space, if one is attached.
    pub capture: Option<CaptureRef>,
    /// Splat layers: the capture the layer had where it was saved, if it
    /// wasn't read again (and `capture` is `None`).
    pub lost_capture: Option<LostCapture>,
    /// Splat layers: crop volumes that hide the splats outside them (or
    /// inside cutting ones), see [`crate::crop`].
    pub crop: Option<Crop>,
    /// Deleted layers stay in [`Snapshot::layers`](crate::Snapshot::layers) so indices stay stable.
    pub removed: bool,
    pub content: LayerContent,
    /// Plugins' own data about the layer, saved in projects: see
    /// [`crate::plugin_data`].
    pub plugin_data: PluginData,
}

impl Layer {
    /// A splat layer.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            transform: Trs::IDENTITY,
            visible: true,
            adjust: ColorAdjust::IDENTITY,
            contact_shadows: ContactShadowSettings::default(),
            relit: true,
            captured_light: 1.0,
            light_baked: false,
            capture: None,
            lost_capture: None,
            crop: None,
            removed: false,
            content: LayerContent::Splats,
            plugin_data: PluginData::new(),
        }
    }

    /// A mesh layer.
    pub fn mesh(name: impl Into<String>, scene: MeshScene) -> Self {
        Self {
            content: LayerContent::Mesh(scene),
            ..Self::new(name)
        }
    }

    /// Whether a splat of this layer centered at `local` (layer space) is
    /// left by its crop, if it has one.
    pub fn keeps(&self, local: glam::Vec3) -> bool {
        self.crop.as_ref().is_none_or(|c| c.keeps(local))
    }

    /// Exists and is visible.
    pub fn is_shown(&self) -> bool {
        self.visible && !self.removed
    }

    /// The mesh scene, if this is a mesh layer.
    pub fn mesh_scene(&self) -> Option<&MeshScene> {
        match &self.content {
            LayerContent::Mesh(scene) => Some(scene),
            LayerContent::Splats => None,
        }
    }

    pub fn is_mesh(&self) -> bool {
        self.mesh_scene().is_some()
    }

    /// Whether the two layers hold the same kind of content, so they can be
    /// merged.
    pub fn same_kind(&self, other: &Layer) -> bool {
        self.is_mesh() == other.is_mesh()
    }
}

/// Bakes a color matrix and opacity factor into the splats at `indices`.
pub(crate) fn bake_color(cloud: &mut SplatsMut<'_>, indices: &[u32], color: Mat3, opacity: f32) {
    let n = cloud.sh_rest_count;
    let per_channel = n / 3;
    let gray = Vec3::splat(0.5);
    for &i in indices {
        let i = i as usize;
        // Color = 0.5 + C0·dc + Σ Y_k·rest_k, so: dc' = (M(0.5 + C0·dc) − 0.5) / C0
        // and every higher coefficient (an RGB triple) simply gets M.
        let base = gray + Vec3::from(cloud.sh_dc[i]) * SH_C0;
        cloud.sh_dc[i] = ((color * base - gray) / SH_C0).into();
        let rest = &mut cloud.sh_rest[i * n..(i + 1) * n];
        for k in 0..per_channel {
            let v = Vec3::new(rest[k], rest[per_channel + k], rest[2 * per_channel + k]);
            let v = color * v;
            rest[k] = v.x;
            rest[per_channel + k] = v.y;
            rest[2 * per_channel + k] = v.z;
        }
        if opacity != 1.0 {
            cloud.opacities[i] = logit(sigmoid(cloud.opacities[i]) * opacity);
        }
    }
}

/// Copies the splats at `indices` with their layers' transforms and color
/// adjustments baked in, so they look the same without any layer.
pub fn extract_world(doc: &Document, indices: &[u32]) -> SplatCloud {
    let mut out = doc.splats().subset(indices);
    for (layer_index, layer) in doc.layers().iter().enumerate() {
        let members: Vec<u32> = indices
            .iter()
            .enumerate()
            .filter(|&(_, &i)| doc.layer_of()[i as usize] as usize == layer_index)
            .map(|(j, _)| j as u32)
            .collect();
        if members.is_empty() {
            continue;
        }
        if layer.adjust != ColorAdjust::IDENTITY {
            bake_color(
                &mut out.slices_mut(),
                &members,
                layer.adjust.matrix(),
                layer.adjust.opacity,
            );
        }
        if layer.transform != Trs::IDENTITY {
            transform_splats(&mut out.slices_mut(), &members, layer.transform.matrix());
        }
    }
    out
}

/// Everything that is visible, flattened to one cloud for export: deleted,
/// hidden and cropped splats and hidden or removed layers are left out.
pub fn flatten(doc: &Document) -> SplatCloud {
    let indices: Vec<u32> = (0..doc.states().len() as u32)
        .filter(|&i| doc.is_drawn(i as usize))
        .collect();
    extract_world(doc, &indices)
}

/// The visible mesh layers as one list of triangles, in world space, for
/// export (hidden faces left out).
pub fn flatten_meshes(doc: &Document) -> FlatMesh {
    let mut out = FlatMesh::default();
    for (i, layer) in doc.layers().iter().enumerate() {
        if let (Some(scene), true) = (doc.scene_as_shown(i), layer.is_shown()) {
            scene.flatten_into(
                doc.layer_matrix(i),
                layer.adjust.matrix(),
                layer.adjust.opacity,
                &mut out,
            );
        }
    }
    out
}

/// The visible mesh layers as one scene, for export: a root node per layer
/// holding `root × ` its transform (`root` can turn the scene's up axis to
/// +Y, say), under it the layer's visible nodes. Color adjustments and node
/// tints are baked into the meshes (see [`crate::tint`]). Hidden faces are
/// left out.
pub fn export_meshes(doc: &Document, root: Mat4) -> MeshScene {
    let mut out = MeshScene::default();
    let mut baker = crate::tint::TintBaker::default();
    for (i, layer) in doc.layers().iter().enumerate() {
        let (Some(scene), true) = (doc.scene_as_shown(i), layer.is_shown()) else {
            continue;
        };

        let layer_node = out.nodes.len();
        out.nodes.push(MeshNode::new(
            layer.name.clone(),
            None,
            root * doc.layer_matrix(i),
        ));
        let resolved = scene.resolve();
        // Where each node went; hidden ones (and so their children) are left out.
        let mut moved_to = vec![None; scene.nodes.len()];
        for (j, (node, r)) in scene.nodes.iter().zip(&resolved).enumerate() {
            if !r.visible {
                continue;
            }
            let parent = match node.parent {
                Some(p) => moved_to[p],
                None => Some(layer_node),
            };
            let mut copy = MeshNode::new(node.name.clone(), parent, node.local);
            copy.mesh = node.mesh.as_ref().map(|mesh| {
                baker.mesh(
                    mesh,
                    layer.adjust.matrix() * r.tint,
                    layer.adjust.opacity * r.opacity,
                )
            });
            moved_to[j] = Some(out.nodes.len());
            out.nodes.push(copy);
        }
    }
    out
}

/// The visible splat layers, for export: a cloud per layer, its drawn splats
/// in the layer's own space with its color adjustment baked in, placed by
/// `root × ` its transform (as in [`export_meshes`]). Layers with no splat
/// drawn are left out.
pub fn export_splats(doc: &Document, root: Mat4) -> Vec<PlacedSplats> {
    let mut out = Vec::new();
    for (i, layer) in doc.layers().iter().enumerate() {
        let drawn: Vec<u32> = doc
            .layer_indices(i)
            .into_iter()
            .filter(|&s| doc.is_drawn(s as usize))
            .collect();
        if drawn.is_empty() {
            continue;
        }
        let mut cloud = doc.splats().subset(&drawn);
        if layer.adjust != ColorAdjust::IDENTITY {
            let all: Vec<u32> = (0..cloud.len() as u32).collect();
            bake_color(
                &mut cloud.slices_mut(),
                &all,
                layer.adjust.matrix(),
                layer.adjust.opacity,
            );
        }
        out.push(PlacedSplats {
            name: layer.name.clone(),
            transform: root * doc.layer_matrix(i),
            cloud,
        });
    }
    out
}

/// Several commands as one undo step.
pub(crate) struct Batch {
    pub name: String,
    pub commands: Vec<Box<dyn Command>>,
}

/// A command as a boxed one (a trait object), if there is one.
pub(crate) fn boxed(command: Option<impl Command + 'static>) -> Option<Box<dyn Command>> {
    command.map(|c| Box::new(c) as Box<dyn Command>)
}

impl Command for Batch {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        for c in &mut self.commands {
            c.apply(doc);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        for c in self.commands.iter_mut().rev() {
            c.revert(doc);
        }
    }
}

/// Adds splats as a new layer (paste, duplicate, import), shown right
/// above the active layer. The new layer becomes active.
pub(crate) struct AddLayer {
    name: String,
    /// The splats to add while the command isn't applied. Applying hands them
    /// to the document and reverting takes them back, so the history holds no
    /// second copy of them (gigabytes when duplicating a big scene).
    data: SplatCloud,
    layer: Layer,
    select: bool,
    /// While applied: what the document needs to take the layer back, and
    /// the layer that was active before.
    added: Option<(AddedLayer, usize)>,
}

impl AddLayer {
    /// `data` is in world space (the new layer starts with no transform).
    /// With `select`, the new splats come in selected.
    ///
    /// The splats go in in Morton order of their positions, whatever order
    /// `data` has them in, so they draw as fast as a file's
    /// ([`SplatCloud::morton_order`]): refer to the new splats as a layer,
    /// not by where they were in `data`.
    pub(crate) fn new(
        name: impl Into<String>,
        mut data: SplatCloud,
        layer: Layer,
        select: bool,
    ) -> Self {
        // Here rather than in `apply`, so that a redo doesn't do it again.
        let order = data.morton_order();
        data.permute(&order);
        Self {
            name: name.into(),
            data,
            layer,
            select,
            added: None,
        }
    }

    /// Adds a mesh layer (`layer` holds the scene).
    pub(crate) fn mesh(name: impl Into<String>, layer: Layer) -> Self {
        Self::new(name, SplatCloud::with_capacity(0, 0), layer, false)
    }
}

impl Command for AddLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        let old_active = doc.active_layer();
        // Shown right above the active layer.
        let above = doc
            .layer_order()
            .iter()
            .position(|&l| l == old_active)
            .map_or(usize::MAX, |p| p + 1);
        let mut state = SplatState::default();
        state.set(SplatState::SELECTED, self.select);
        // Taken (leaving an empty cloud): the document drops it once copied.
        let data = std::mem::take(&mut self.data);
        let added = doc.add_layer(self.layer.clone(), data, state, above);
        doc.set_active_layer(added.index());
        self.added = Some((added, old_active));
    }

    fn revert(&mut self, doc: &mut Document) {
        let Some((added, old_active)) = self.added.take() else {
            return;
        };
        // Later commands are undone already, so the layer is the last one.
        let (_, data) = doc.undo_add_layer(added);
        self.data = data;
        doc.set_active_layer(old_active);
    }
}

/// Changes the order layers are shown in ([`Snapshot::layer_order`](crate::Snapshot::layer_order)).
pub(crate) struct SetLayerOrder {
    old: Vec<usize>,
    new: Vec<usize>,
}

impl SetLayerOrder {
    /// Moves `layer` right above (or below) layer `target` in the shown
    /// order; `None` if that changes nothing.
    pub(crate) fn moving(doc: &Document, layer: usize, target: usize, above: bool) -> Option<Self> {
        let old = doc.layer_order().to_vec();
        if layer == target || !old.contains(&target) {
            return None;
        }
        let mut new = old.clone();
        new.retain(|&l| l != layer);
        let at = new.iter().position(|&l| l == target)? + usize::from(above);
        new.insert(at, layer);
        (new != old).then_some(Self { old, new })
    }
}

impl Command for SetLayerOrder {
    fn name(&self) -> &str {
        "Move Layer"
    }

    fn apply(&mut self, doc: &mut Document) {
        doc.set_layer_order(self.new.clone());
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.set_layer_order(self.old.clone());
    }
}

/// Changes a layer's settings (name, visibility, transform, color).
pub(crate) struct SetLayer {
    pub name: String,
    pub index: usize,
    pub old: Layer,
    pub new: Layer,
}

impl Command for SetLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        *doc.layer_mut(self.index) = self.new.clone();
    }

    fn revert(&mut self, doc: &mut Document) {
        *doc.layer_mut(self.index) = self.old.clone();
    }
}

/// Removes a layer (its splats stay in the data, hidden with it).
pub(crate) struct RemoveLayer {
    index: usize,
    old_active: usize,
}

impl RemoveLayer {
    pub(crate) fn new(index: usize) -> Self {
        Self {
            index,
            old_active: 0,
        }
    }
}

impl Command for RemoveLayer {
    fn name(&self) -> &str {
        "Delete Layer"
    }

    fn apply(&mut self, doc: &mut Document) {
        self.old_active = doc.active_layer();
        doc.layer_mut(self.index).removed = true;
        if doc.active_layer() == self.index {
            doc.set_active_layer(doc.fallback_layer(self.index));
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.layer_mut(self.index).removed = false;
        doc.set_active_layer(self.old_active);
    }
}

/// Moves all splats (or mesh nodes) of layer `src` into layer `dst`, baking
/// the difference in transform and color so they look the same, then
/// removes `src`.
pub(crate) struct MergeLayer {
    src: usize,
    dst: usize,
    kind: MergeKind,
    old_active: usize,
}

enum MergeKind {
    Splats {
        indices: Vec<u32>,
        /// Transform from `src`'s local space into `dst`'s.
        local: Mat4,
        color: Mat3,
        opacity: f32,
    },
    /// The difference goes into the moved root nodes' transforms and tints,
    /// so nothing is baked into vertices. Mesh nodes are cheap to copy, so
    /// the scene is simply kept from before and after.
    Meshes { old: MeshScene, merged: MeshScene },
}

impl MergeLayer {
    /// Returns `None` if `src` and `dst` are the same layer or hold
    /// different kinds of content (splats and meshes don't mix).
    pub(crate) fn new(doc: &Document, src: usize, dst: usize) -> Option<Self> {
        let (s, d) = (&doc.layers()[src], &doc.layers()[dst]);
        if src == dst || !s.same_kind(d) {
            return None;
        }
        // dst's adjustment is still applied when rendering, so bake
        // dst⁻¹ · src: the merged content then looks exactly as before.
        let color = d.adjust.matrix().inverse() * s.adjust.matrix();
        let local = d.transform.matrix().inverse() * s.transform.matrix();
        let opacity = s.adjust.opacity / d.adjust.opacity.max(1e-3);
        let kind = match (&s.content, &d.content) {
            (LayerContent::Mesh(from), LayerContent::Mesh(into)) => {
                let mut merged = into.clone();
                merged.append(from, local, color, opacity);
                MergeKind::Meshes {
                    old: into.clone(),
                    merged,
                }
            }
            _ => MergeKind::Splats {
                indices: (0..doc.layer_of().len() as u32)
                    .filter(|&i| doc.layer_of()[i as usize] as usize == src)
                    .collect(),
                local,
                color,
                opacity,
            },
        };
        Some(Self {
            src,
            dst,
            kind,
            old_active: doc.active_layer(),
        })
    }
}

impl Command for MergeLayer {
    fn name(&self) -> &str {
        "Merge Layers"
    }

    fn apply(&mut self, doc: &mut Document) {
        match &self.kind {
            MergeKind::Splats {
                indices,
                local,
                color,
                opacity,
            } => {
                let splats = &mut doc.edit_splats(indices).splats;
                bake_color(splats, indices, *color, *opacity);
                transform_splats(splats, indices, *local);
                doc.move_to_layer(indices, self.dst);
            }
            MergeKind::Meshes { merged, .. } => {
                doc.layer_mut(self.dst).content = LayerContent::Mesh(merged.clone());
            }
        }
        doc.layer_mut(self.src).removed = true;
        doc.set_active_layer(self.dst);
    }

    fn revert(&mut self, doc: &mut Document) {
        match &self.kind {
            MergeKind::Splats {
                indices,
                local,
                color,
                opacity,
            } => {
                doc.move_to_layer(indices, self.src);
                let splats = &mut doc.edit_splats(indices).splats;
                transform_splats(splats, indices, local.inverse());
                bake_color(splats, indices, color.inverse(), 1.0 / opacity);
            }
            MergeKind::Meshes { old, .. } => {
                doc.layer_mut(self.dst).content = LayerContent::Mesh(old.clone());
            }
        }
        doc.layer_mut(self.src).removed = false;
        doc.set_active_layer(self.old_active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DocumentParts, Edit, Faces, History, Named, SelectionChange, SelectionMode, Splats,
    };

    fn cloud(n: usize) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(n, 9);
        for i in 0..n {
            c.positions.push([i as f32, 0.0, 0.0]);
            c.scales.push([0.1f32.ln(); 3]);
            c.rotations.push([1.0, 0.0, 0.0, 0.0]);
            c.opacities.push(1.0);
            c.sh_dc.push([0.3, -0.2, 0.5]);
            c.sh_rest.extend((0..9).map(|k| k as f32 * 0.1));
        }
        c
    }

    /// Added splats go in in Morton order, and undoing and redoing the
    /// addition keeps them so.
    #[test]
    fn added_splats_go_in_in_morton_order() {
        let mut doc = Document::new(cloud(2), "a");
        // Along x, from the far end back.
        let mut added = cloud(4);
        added.positions.reverse();
        let mut history = History::default();
        history.execute(
            &mut doc,
            Box::new(AddLayer::new("Add", added, Layer::new("b"), false)),
        );
        let x =
            |doc: &Document| -> Vec<f32> { doc.splats().positions.iter().map(|p| p[0]).collect() };
        assert_eq!(x(&doc), [0.0, 1.0, 0.0, 1.0, 2.0, 3.0]);
        history.undo(&mut doc);
        assert_eq!(doc.len(), 2);
        history.redo(&mut doc);
        assert_eq!(x(&doc), [0.0, 1.0, 0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn add_layer_hands_its_splats_to_the_document_and_back() {
        // Fewer SH coefficients and no filter than the document, then more
        // and a filter: the splats come back from undo as they were given.
        let mut plain = SplatCloud::with_capacity(2, 0);
        for i in 0..2 {
            plain.positions.push([i as f32, 1.0, 0.0]);
            plain.scales.push([0.0; 3]);
            plain.rotations.push([1.0, 0.0, 0.0, 0.0]);
            plain.opacities.push(0.5);
            plain.sh_dc.push([0.1; 3]);
        }
        let mut filtered = cloud(3);
        filtered.filter_3d = Some(vec![0.01, 0.02, 0.03]);

        for (base, added) in [(filtered.clone(), plain.clone()), (plain, filtered)] {
            let mut doc = Document::new(base, "a");
            crate::assert_undoes(
                &mut doc,
                AddLayer::new("Add", added.clone(), Layer::new("b"), false),
            );

            let mut add = AddLayer::new("Add", added.clone(), Layer::new("b"), false);
            add.apply(&mut doc);
            assert!(add.data.is_empty(), "the history keeps no copy");
            add.revert(&mut doc);
            let back = &add.data;
            assert_eq!(back.positions, added.positions);
            assert_eq!(back.sh_rest_count, added.sh_rest_count);
            assert_eq!(back.sh_rest, added.sh_rest);
            assert_eq!(back.filter_3d, added.filter_3d);
        }
    }

    #[test]
    fn layers_are_shown_in_their_own_order() {
        let mut doc = Document::new(cloud(2), "a");
        let mut history = History::default();
        let add = |name: &str| AddLayer::new(name, cloud(1), Layer::new(name), false);
        history.execute(&mut doc, Box::new(add("b")));
        history.execute(&mut doc, Box::new(add("c")));
        assert_eq!(doc.layer_order(), [0, 1, 2]);
        // A new layer goes right above the active one, not on top.
        doc.set_active_layer(0);
        history.execute(&mut doc, Box::new(add("d")));
        assert_eq!(doc.layer_order(), [0, 3, 1, 2]);
        history.undo(&mut doc);
        assert_eq!(doc.layer_order(), [0, 1, 2]);
        assert_eq!(doc.active_layer(), 0);

        // Moving: above or below another layer; nothing if it wouldn't move.
        assert!(SetLayerOrder::moving(&doc, 2, 1, true).is_none());
        let to_bottom = SetLayerOrder::moving(&doc, 2, 0, false).unwrap();
        history.execute(&mut doc, Box::new(to_bottom));
        assert_eq!(doc.layer_order(), [2, 0, 1]);
        let up = SetLayerOrder::moving(&doc, 2, 1, true).unwrap();
        history.execute(&mut doc, Box::new(up));
        assert_eq!(doc.layer_order(), [0, 1, 2]);
        history.undo(&mut doc);
        assert_eq!(doc.layer_order(), [2, 0, 1]);

        // Removing the active layer falls back to the one shown below it.
        doc.set_active_layer(0);
        history.execute(&mut doc, Box::new(RemoveLayer::new(0)));
        assert_eq!(doc.active_layer(), 2);
    }

    #[test]
    fn a_saved_layer_order_is_completed() {
        // Stale or repeated entries are ignored; missing layers go on top.
        let doc = Document::from_parts(DocumentParts {
            splats: cloud(2),
            states: Vec::new(),
            layer_of: Vec::new(),
            layers: vec![Layer::new("a"), Layer::new("b"), Layer::new("c")],
            layer_order: vec![9, 1, 1],
            faces: Default::default(),
            active_layer: 7,
            units_per_meter: None,
            up_axis: Default::default(),
            plugin_data: Default::default(),
            measurements: Vec::new(),
            views: Vec::new(),
            paths: Vec::new(),
        })
        .unwrap();
        assert_eq!(doc.layer_order(), [1, 0, 2]);
        assert_eq!(doc.active_layer(), 2);
    }

    #[test]
    fn color_matrix_keeps_gray_and_identity() {
        let m = ColorAdjust {
            hue_deg: 70.0,
            saturation: 0.4,
            brightness: 1.0,
            opacity: 1.0,
        }
        .matrix();
        assert!((m * Vec3::splat(0.5) - Vec3::splat(0.5)).length() < 1e-5);
        assert!(
            ColorAdjust::IDENTITY
                .matrix()
                .abs_diff_eq(Mat3::IDENTITY, 1e-6)
        );
    }

    #[test]
    fn paste_adds_a_selected_layer_and_undo_removes_it() {
        let mut doc = Document::new(cloud(4), "base");
        let mut history = History::default();
        let select = SelectionChange::from_fn("t", &doc, |i, _| i < 2).unwrap();
        history.execute(&mut doc, Box::new(select));

        let copied = extract_world(&doc, &doc.selected_indices());
        let none = SelectionChange::from_fn("t", &doc, |_, _| false).unwrap();
        let paste = AddLayer::new("Paste", copied, Layer::new("Pasted"), true);
        history.execute(
            &mut doc,
            Box::new(Batch {
                name: "Paste".into(),
                commands: vec![Box::new(none), Box::new(paste)],
            }),
        );
        assert_eq!(doc.splats().len(), 6);
        assert_eq!(doc.layers().len(), 2);
        assert_eq!(doc.active_layer(), 1);
        assert_eq!(doc.selected_indices(), [4, 5]);
        assert_eq!(doc.splats().positions[5], [1.0, 0.0, 0.0]);

        history.undo(&mut doc);
        assert_eq!(doc.splats().len(), 4);
        assert_eq!(doc.layers().len(), 1);
        assert_eq!(doc.selected_indices(), [0, 1]);
    }

    #[test]
    fn merge_bakes_transform_and_color_and_undoes_cleanly() {
        let mut doc = Document::new(cloud(2), "a");
        let mut b = Layer::new("b");
        b.transform.translation = Vec3::new(0.0, 5.0, 0.0);
        b.adjust.hue_deg = 40.0;
        b.adjust.opacity = 0.5;
        let add = AddLayer::new("Add", cloud(2), b, false);
        let mut history = History::default();
        history.execute(&mut doc, Box::new(add));
        let before = extract_world(&doc, &[0, 1, 2, 3]);

        let merge = MergeLayer::new(&doc, 1, 0).unwrap();
        history.execute(&mut doc, Box::new(merge));
        assert!(doc.layers()[1].removed);
        assert_eq!(doc.layer_of(), [0, 0, 0, 0]);
        // Merging must not change how anything looks.
        let after = extract_world(&doc, &[0, 1, 2, 3]);
        for i in 0..4 {
            let (p, q) = (
                Vec3::from(before.positions[i]),
                Vec3::from(after.positions[i]),
            );
            assert!((p - q).length() < 1e-5);
            let (c, d) = (Vec3::from(before.sh_dc[i]), Vec3::from(after.sh_dc[i]));
            assert!((c - d).length() < 1e-4, "{c} vs {d}");
            assert!((before.opacities[i] - after.opacities[i]).abs() < 1e-4);
        }

        history.undo(&mut doc);
        assert!(!doc.layers()[1].removed);
        // Undo applies the inverse bake: equal up to float rounding.
        let dc = Vec3::from(doc.splats().sh_dc[2]);
        assert!((dc - Vec3::new(0.3, -0.2, 0.5)).length() < 1e-5, "{dc}");
    }

    #[test]
    fn hidden_and_removed_layers_are_not_selectable_or_exported() {
        let mut doc = Document::new(cloud(2), "a");
        let mut history = History::default();
        history.execute(
            &mut doc,
            Box::new(AddLayer::new("Add", cloud(3), Layer::new("b"), false)),
        );
        assert_eq!(flatten(&doc).len(), 5);
        let mut hidden = doc.layers()[1].clone();
        hidden.visible = false;
        let hide = SetLayer {
            name: "Hide".into(),
            index: 1,
            old: doc.layers()[1].clone(),
            new: hidden,
        };
        history.execute(&mut doc, Box::new(hide));
        assert_eq!(flatten(&doc).len(), 2);
        // In every layer: an edit selects in the active one only.
        let all = SelectionChange::from_fn("t", &doc, |_, _| true).unwrap();
        history.execute(&mut doc, Box::new(all));
        assert_eq!(doc.selected_indices(), [0, 1]);

        history.execute(&mut doc, Box::new(RemoveLayer::new(0)));
        assert_eq!(doc.active_layer(), 1);
        assert_eq!(flatten(&doc).len(), 0);
    }

    /// Mesh formats get the exported scene; one that writes a flat mesh
    /// (PLY) flattens it, which must give what `flatten_meshes` does.
    #[test]
    fn a_flattened_export_is_the_flattened_document() {
        use std::sync::Arc;

        use crate::mesh::{Material, Mesh, Primitive};
        let material = Arc::new(Material {
            base_color: [0.8, 0.5, 0.25, 1.0],
            ..Material::default()
        });
        let mut primitive = Primitive::new(
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
            ],
            None,
            vec![0, 1, 2, 2, 1, 3],
            material,
        );
        primitive.colors = Some(vec![
            [1.0, 0.5, 0.5, 1.0],
            [0.5, 1.0, 0.5, 0.8],
            [1.0; 4],
            [0.2; 4],
        ]);
        let mut scene = MeshScene::default();
        let mut parent = MeshNode::new("parent", None, Mat4::from_rotation_z(0.3));
        parent.tint = Mat3::from_diagonal(Vec3::new(1.0, 0.5, 0.8));
        scene.nodes.push(parent);
        let mut child = MeshNode::new("child", Some(0), Mat4::from_translation(Vec3::X));
        child.mesh = Some(Arc::new(Mesh::new("quad", vec![primitive])));
        scene.nodes.push(child);
        let mut layer = Layer::mesh("m", scene);
        layer.transform = Trs {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: glam::Quat::from_rotation_y(0.5),
            scale: Vec3::splat(2.0),
        };
        layer.adjust = ColorAdjust {
            hue_deg: 30.0,
            saturation: 0.6,
            brightness: 1.3,
            opacity: 0.7,
        };
        let doc = Document::with_layer(layer);

        let expected = flatten_meshes(&doc);
        let mut got = FlatMesh::default();
        export_meshes(&doc, Mat4::IDENTITY).flatten_into(
            Mat4::IDENTITY,
            Mat3::IDENTITY,
            1.0,
            &mut got,
        );
        assert_eq!(got.indices, expected.indices);
        let close = |a: &[[f32; 4]], b: &[[f32; 4]]| {
            a.iter()
                .flatten()
                .zip(b.iter().flatten())
                .all(|(x, y)| (x - y).abs() < 1e-5)
        };
        let to4 = |v: &[[f32; 3]]| {
            v.iter()
                .map(|p| [p[0], p[1], p[2], 0.0])
                .collect::<Vec<_>>()
        };
        assert!(close(&to4(&got.positions), &to4(&expected.positions)));
        assert!(close(&to4(&got.normals), &to4(&expected.normals)));
        assert!(
            close(&got.colors, &expected.colors),
            "{:?} vs {:?}",
            got.colors,
            expected.colors
        );
    }

    fn triangle_scene() -> MeshScene {
        use crate::mesh::{Material, Mesh, Primitive};
        let p = Primitive::new(
            vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            None,
            vec![0, 1, 2],
            std::sync::Arc::new(Material::default()),
        );
        MeshScene::single(Mesh::new("tri", vec![p]))
    }

    #[test]
    fn layer_selections_combine_splats_and_faces_by_mode() {
        // Layers: 0 = 3 splats, 1 = 2 splats, 2 = a one-triangle mesh.
        let mut doc = Document::new(cloud(3), "a");
        let mut history = History::default();
        history.execute(
            &mut doc,
            Box::new(AddLayer::new("Add", cloud(2), Layer::new("b"), false)),
        );
        history.execute(
            &mut doc,
            Box::new(AddLayer::mesh("Import", Layer::mesh("m", triangle_scene()))),
        );
        let splats = |doc: &Document| -> Vec<usize> {
            (0..doc.splats().len())
                .filter(|&i| doc.is_selected(i))
                .collect()
        };
        // `history` is a parameter, not captured: a closure that captured it
        // would borrow it mutably for as long as the closure lives. The
        // layer is made active first, as the app does: the selection lies
        // in the active layer.
        let select = |history: &mut History, doc: &mut Document, layer, mode| {
            doc.set_active_layer(layer);
            let edit = Edit::Batch(vec![
                Edit::Select {
                    splats: Splats::Layer(layer),
                    mode,
                },
                Edit::SelectFaces {
                    faces: Faces::Layer(layer),
                    mode,
                },
            ]);
            let named = Named::new("t", edit, doc);
            history.apply(doc, named).expect("edit applies")
        };

        assert!(select(&mut history, &mut doc, 1, SelectionMode::Set));
        assert_eq!((splats(&doc), doc.selected_face_count()), (vec![3, 4], 0));
        // Set replaces faces and splats alike, also another layer's.
        assert!(select(&mut history, &mut doc, 0, SelectionMode::Set));
        assert_eq!(
            (splats(&doc), doc.selected_face_count()),
            (vec![0, 1, 2], 0)
        );
        assert!(select(&mut history, &mut doc, 2, SelectionMode::Set));
        assert_eq!((splats(&doc), doc.selected_face_count()), (vec![], 1));

        // Another layer than the active one's contents count as not named.
        doc.set_active_layer(0);
        let other = Edit::Select {
            splats: Splats::Layer(1),
            mode: SelectionMode::Add,
        };
        let other = Named::new("t", other, &doc);
        assert!(!history.apply(&mut doc, other).unwrap());

        // In the active layer, the modes combine as usual.
        assert!(select(&mut history, &mut doc, 0, SelectionMode::Set));
        assert!(!select(&mut history, &mut doc, 0, SelectionMode::Intersect));
        assert!(select(&mut history, &mut doc, 0, SelectionMode::Subtract));
        assert!(splats(&doc).is_empty());
        assert!(!select(&mut history, &mut doc, 0, SelectionMode::Subtract));

        // A hidden layer gets nothing; Set still clears the rest.
        assert!(select(&mut history, &mut doc, 0, SelectionMode::Set));
        doc.layer_mut(1).visible = false;
        assert!(select(&mut history, &mut doc, 1, SelectionMode::Set));
        assert!(splats(&doc).is_empty());
        assert!(!select(&mut history, &mut doc, 1, SelectionMode::Add));

        history.undo(&mut doc);
        assert_eq!(splats(&doc), vec![0, 1, 2]);
    }

    #[test]
    fn mesh_layers_merge_with_mesh_layers_only() {
        let mut doc = Document::new(cloud(2), "splats");
        let mut history = History::default();
        let mut a = Layer::mesh("a", triangle_scene());
        a.transform.translation = Vec3::X;
        a.transform.scale = Vec3::splat(2.0);
        let b = Layer::mesh("b", triangle_scene());
        history.execute(&mut doc, Box::new(AddLayer::mesh("Import", a)));
        history.execute(&mut doc, Box::new(AddLayer::mesh("Import", b)));
        assert_eq!(doc.splats().len(), 2);
        assert_eq!(doc.layers().len(), 3);
        assert_eq!(doc.active_layer(), 2);
        assert!(MergeLayer::new(&doc, 1, 0).is_none());

        let before = doc.layers()[1]
            .mesh_scene()
            .unwrap()
            .bounds(doc.layer_matrix(1));
        let merge = MergeLayer::new(&doc, 1, 2).unwrap();
        history.execute(&mut doc, Box::new(merge));
        assert!(doc.layers()[1].removed);
        let merged = doc.layers()[2].mesh_scene().unwrap();
        assert_eq!(merged.nodes.len(), 2);
        // The moved node stays where it was.
        let moved = MeshScene {
            nodes: vec![merged.nodes[1].clone()],
        };
        assert_eq!(moved.bounds(doc.layer_matrix(2)), before);

        history.undo(&mut doc);
        assert_eq!(doc.layers()[2].mesh_scene().unwrap().nodes.len(), 1);
        assert!(!doc.layers()[1].removed);
        history.undo(&mut doc);
        history.undo(&mut doc);
        assert_eq!(doc.layers().len(), 1);
    }
}
