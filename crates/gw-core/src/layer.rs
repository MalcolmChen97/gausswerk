//! Layers: groups of splats (or a mesh scene) with their own transform,
//! visibility and color adjustment, plus copying splats out of the document
//! and merging layers.

use glam::{Mat3, Mat4, Vec3};

use crate::capture::CaptureRef;
use crate::crop::Crop;
use crate::mesh::{FlatMesh, MeshNode, MeshScene};
use crate::plugin_data::PluginData;
use crate::transform::transform_splats;
use crate::{Command, Document, SelectionChange, SelectionMode, SplatCloud, SplatState, Trs};

/// Zeroth-order spherical-harmonic basis constant.
const SH_C0: f32 = 0.282_094_8;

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
    /// The splats in [`Document::splats`] whose [`Document::layer_of`] entry
    /// points at this layer.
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
    /// (Lighting tab). Off for layers that aren't lit surfaces, like a sky.
    pub relit: bool,
    /// Splat layers: the capture (COLMAP cameras, priors) the splats were
    /// trained from, in the layer's local space, if one is attached.
    pub capture: Option<CaptureRef>,
    /// Splat layers: crop volumes that hide the splats outside them (or
    /// inside cutting ones), see [`crate::crop`].
    pub crop: Option<Crop>,
    /// Deleted layers stay in [`Document::layers`] so indices stay stable.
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
            capture: None,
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

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

/// Bakes a color matrix and opacity factor into the splats at `indices`.
pub fn bake_color(cloud: &mut SplatCloud, indices: &[u32], color: Mat3, opacity: f32) {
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
    let mut out = doc.splats.subset(indices);
    for (layer_index, layer) in doc.layers.iter().enumerate() {
        let members: Vec<u32> = indices
            .iter()
            .enumerate()
            .filter(|&(_, &i)| doc.layer_of[i as usize] as usize == layer_index)
            .map(|(j, _)| j as u32)
            .collect();
        if members.is_empty() {
            continue;
        }
        if layer.adjust != ColorAdjust::IDENTITY {
            bake_color(
                &mut out,
                &members,
                layer.adjust.matrix(),
                layer.adjust.opacity,
            );
        }
        if layer.transform != Trs::IDENTITY {
            transform_splats(&mut out, &members, layer.transform.matrix());
        }
    }
    out
}

/// Everything that is visible, flattened to one cloud for export: deleted,
/// hidden and cropped splats and hidden or removed layers are left out.
pub fn flatten(doc: &Document) -> SplatCloud {
    let indices: Vec<u32> = (0..doc.state.len() as u32)
        .filter(|&i| doc.is_drawn(i as usize))
        .collect();
    extract_world(doc, &indices)
}

/// The visible mesh layers as one list of triangles, in world space, for
/// export (hidden faces left out).
pub fn flatten_meshes(doc: &Document) -> FlatMesh {
    let mut out = FlatMesh::default();
    for (i, layer) in doc.layers.iter().enumerate() {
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
    for (i, layer) in doc.layers.iter().enumerate() {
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

/// Several commands as one undo step.
pub struct Batch {
    pub name: String,
    pub commands: Vec<Box<dyn Command>>,
}

impl Batch {
    /// The commands there are as one undo step named `name`: the one itself
    /// if there is only one, `None` if there are none. With [`boxed`], e.g.
    /// `Batch::of("Hide", [boxed(splat_edit), boxed(face_edit)])`.
    pub fn of(
        name: &str,
        commands: impl IntoIterator<Item = Option<Box<dyn Command>>>,
    ) -> Option<Box<dyn Command>> {
        let mut commands: Vec<Box<dyn Command>> = commands.into_iter().flatten().collect();
        match commands.len() {
            0 => None,
            1 => commands.pop(),
            _ => Some(Box::new(Batch {
                name: name.into(),
                commands,
            })),
        }
    }
}

/// Combines everything in layer `layer`, its splats or its mesh faces, with
/// the selection using `mode`, as one undo step: [`SelectionMode::Set`]
/// selects just the layer (splats and faces elsewhere are deselected),
/// `Add` adds it, and so on. Hidden and locked splats and faces keep their
/// selection, as do hidden layers (so a hidden layer itself gets nothing).
/// `None` if nothing changes.
pub fn select_layer(doc: &Document, layer: usize, mode: SelectionMode) -> Option<Box<dyn Command>> {
    let name = match mode {
        SelectionMode::Set => "Select Layer",
        SelectionMode::Add => "Add Layer to Selection",
        SelectionMode::Subtract => "Deselect Layer",
        SelectionMode::Intersect => "Intersect Selection with Layer",
    };
    let splats = SelectionChange::from_fn(name, doc, |i, selected| {
        mode.combine(selected, doc.layer_of[i] as usize == layer)
    });
    let faces = crate::faces::FaceChange::select_layer(name, doc, layer, mode);
    Batch::of(name, [boxed(splats), boxed(faces)])
}

/// A command as a boxed one (a trait object), if there is one.
pub fn boxed(command: Option<impl Command + 'static>) -> Option<Box<dyn Command>> {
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
pub struct AddLayer {
    name: String,
    /// The splats to add while the command isn't applied. Applying hands them
    /// to the document and reverting takes them back, so the history holds no
    /// second copy of them (gigabytes when duplicating a big scene).
    data: SplatCloud,
    /// `data`'s own SH count and whether it had a Mip-Splatting filter: the
    /// document may give the splats more of both (zeros), dropped on revert.
    data_sh_rest_count: usize,
    data_has_filter: bool,
    layer: Layer,
    select: bool,
    /// Filled in on apply, for revert.
    start: usize,
    old_sh_rest_count: usize,
    old_active: usize,
    old_order: Vec<usize>,
}

impl AddLayer {
    /// `data` is in world space (the new layer starts with no transform).
    /// With `select`, the new splats come in selected.
    pub fn new(name: impl Into<String>, data: SplatCloud, layer: Layer, select: bool) -> Self {
        Self {
            name: name.into(),
            data_sh_rest_count: data.sh_rest_count,
            data_has_filter: data.filter_3d.is_some(),
            data,
            layer,
            select,
            start: 0,
            old_sh_rest_count: 0,
            old_active: 0,
            old_order: Vec::new(),
        }
    }

    /// Adds a mesh layer (`layer` holds the scene).
    pub fn mesh(name: impl Into<String>, layer: Layer) -> Self {
        Self::new(name, SplatCloud::with_capacity(0, 0), layer, false)
    }
}

impl Command for AddLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.start = doc.splats.len();
        self.old_sh_rest_count = doc.splats.sh_rest_count;
        self.old_active = doc.active_layer;
        // Keep the richest color data of the two.
        // Taken (leaving an empty cloud) and dropped after the copy.
        let data = std::mem::take(&mut self.data);
        if data.sh_rest_count > doc.splats.sh_rest_count {
            doc.splats.set_sh_rest_count(data.sh_rest_count);
        }
        doc.splats.append(&data);
        drop(data);
        let layer = doc.layers.len();
        doc.layers.push(self.layer.clone());
        let mut state = SplatState::default();
        state.set(SplatState::SELECTED, self.select);
        doc.state.resize(doc.splats.len(), state);
        doc.layer_of.resize(doc.splats.len(), layer as u16);
        // Shown right above the active layer.
        self.old_order = doc.layer_order.clone();
        let mut order = doc.layers_in_order();
        order.retain(|&l| l != layer);
        let above = order
            .iter()
            .position(|&l| l == self.old_active)
            .map_or(order.len(), |p| p + 1);
        order.insert(above, layer);
        doc.layer_order = order;
        doc.active_layer = layer;
        // Only the appended splats are new, unless the SH layout grew, which
        // changes every splat's SH. (The app's sync uploads everything then
        // and writes no ranges, so marking them all costs it nothing.)
        let added = self.start..doc.splats.len();
        if doc.splats.sh_rest_count != self.old_sh_rest_count {
            doc.dirty.splats.mark_all();
        } else {
            doc.dirty.splats.mark_range(added.clone());
        }
        doc.dirty.state.mark_range(added);
    }

    fn revert(&mut self, doc: &mut Document) {
        // Later commands are undone already, so the tail is what apply added.
        let mut data = doc.splats.split_off(self.start);
        data.set_sh_rest_count(self.data_sh_rest_count);
        if !self.data_has_filter {
            data.filter_3d = None;
        }
        self.data = data;
        if doc.splats.sh_rest_count != self.old_sh_rest_count {
            doc.splats.set_sh_rest_count(self.old_sh_rest_count);
            doc.dirty.splats.mark_all();
        }
        if doc
            .splats
            .filter_3d
            .as_ref()
            .is_some_and(|f| f.iter().all(|&v| v == 0.0))
        {
            doc.splats.filter_3d = None;
        }
        doc.state.truncate(self.start);
        doc.layer_of.truncate(self.start);
        doc.layers.pop();
        doc.layer_order = std::mem::take(&mut self.old_order);
        doc.active_layer = self.old_active;
        // Otherwise nothing to mark: the remaining splats are unchanged (a
        // missing filter is a zero one), and renderers notice the smaller
        // count themselves.
    }
}

/// Changes the order layers are shown in ([`Document::layer_order`]).
pub struct SetLayerOrder {
    old: Vec<usize>,
    new: Vec<usize>,
}

impl SetLayerOrder {
    /// Moves `layer` right above (or below) layer `target` in the shown
    /// order; `None` if that changes nothing.
    pub fn moving(doc: &Document, layer: usize, target: usize, above: bool) -> Option<Self> {
        let old = doc.layers_in_order();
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
        // Nothing to mark dirty: the order only changes how layers are listed.
        doc.layer_order = self.new.clone();
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.layer_order = self.old.clone();
    }
}

/// Changes a layer's settings (name, visibility, transform, color).
pub struct SetLayer {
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
        // Nothing to mark dirty: renderers get layer settings every frame.
        doc.layers[self.index] = self.new.clone();
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.layers[self.index] = self.old.clone();
    }
}

/// Removes a layer (its splats stay in the data, hidden with it).
pub struct RemoveLayer {
    index: usize,
    old_active: usize,
}

impl RemoveLayer {
    pub fn new(index: usize) -> Self {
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
        self.old_active = doc.active_layer;
        doc.layers[self.index].removed = true;
        if doc.active_layer == self.index {
            doc.active_layer = doc.fallback_layer(self.index);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.layers[self.index].removed = false;
        doc.active_layer = self.old_active;
    }
}

/// Moves all splats (or mesh nodes) of layer `src` into layer `dst`, baking
/// the difference in transform and color so they look the same, then
/// removes `src`.
pub struct MergeLayer {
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
    pub fn new(doc: &Document, src: usize, dst: usize) -> Option<Self> {
        let (s, d) = (&doc.layers[src], &doc.layers[dst]);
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
                indices: (0..doc.layer_of.len() as u32)
                    .filter(|&i| doc.layer_of[i as usize] as usize == src)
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
            old_active: doc.active_layer,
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
                bake_color(&mut doc.splats, indices, *color, *opacity);
                transform_splats(&mut doc.splats, indices, *local);
                for &i in indices {
                    doc.layer_of[i as usize] = self.dst as u16;
                }
                doc.dirty.splats.mark_indices(indices);
                doc.dirty.state.mark_indices(indices);
            }
            MergeKind::Meshes { merged, .. } => {
                doc.layers[self.dst].content = LayerContent::Mesh(merged.clone());
            }
        }
        doc.layers[self.src].removed = true;
        doc.active_layer = self.dst;
    }

    fn revert(&mut self, doc: &mut Document) {
        match &self.kind {
            MergeKind::Splats {
                indices,
                local,
                color,
                opacity,
            } => {
                for &i in indices {
                    doc.layer_of[i as usize] = self.src as u16;
                }
                transform_splats(&mut doc.splats, indices, local.inverse());
                bake_color(&mut doc.splats, indices, color.inverse(), 1.0 / opacity);
                doc.dirty.splats.mark_indices(indices);
                doc.dirty.state.mark_indices(indices);
            }
            MergeKind::Meshes { old, .. } => {
                doc.layers[self.dst].content = LayerContent::Mesh(old.clone());
            }
        }
        doc.layers[self.src].removed = false;
        doc.active_layer = self.old_active;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{History, SelectionChange};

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
        assert_eq!(doc.layers_in_order(), [0, 1, 2]);
        // A new layer goes right above the active one, not on top.
        doc.active_layer = 0;
        history.execute(&mut doc, Box::new(add("d")));
        assert_eq!(doc.layers_in_order(), [0, 3, 1, 2]);
        history.undo(&mut doc);
        assert_eq!(doc.layers_in_order(), [0, 1, 2]);
        assert_eq!(doc.active_layer, 0);

        // Moving: above or below another layer; nothing if it wouldn't move.
        assert!(SetLayerOrder::moving(&doc, 2, 1, true).is_none());
        let to_bottom = SetLayerOrder::moving(&doc, 2, 0, false).unwrap();
        history.execute(&mut doc, Box::new(to_bottom));
        assert_eq!(doc.layers_in_order(), [2, 0, 1]);
        let up = SetLayerOrder::moving(&doc, 2, 1, true).unwrap();
        history.execute(&mut doc, Box::new(up));
        assert_eq!(doc.layers_in_order(), [0, 1, 2]);
        history.undo(&mut doc);
        assert_eq!(doc.layers_in_order(), [2, 0, 1]);

        // Removing the active layer falls back to the one shown below it.
        doc.active_layer = 0;
        history.execute(&mut doc, Box::new(RemoveLayer::new(0)));
        assert_eq!(doc.active_layer, 2);
        // Stale or repeated entries are ignored; missing layers go on top.
        doc.layer_order = vec![9, 1, 1];
        assert_eq!(doc.layers_in_order(), [1, 0, 2]);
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
        let none = SelectionChange::select_none(&doc).unwrap();
        let paste = AddLayer::new("Paste", copied, Layer::new("Pasted"), true);
        history.execute(
            &mut doc,
            Box::new(Batch {
                name: "Paste".into(),
                commands: vec![Box::new(none), Box::new(paste)],
            }),
        );
        assert_eq!(doc.splats.len(), 6);
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.active_layer, 1);
        assert_eq!(doc.selected_indices(), [4, 5]);
        assert_eq!(doc.splats.positions[5], [1.0, 0.0, 0.0]);

        history.undo(&mut doc);
        assert_eq!(doc.splats.len(), 4);
        assert_eq!(doc.layers.len(), 1);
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
        assert!(doc.layers[1].removed);
        assert_eq!(doc.layer_of, [0, 0, 0, 0]);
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
        assert!(!doc.layers[1].removed);
        // Undo applies the inverse bake: equal up to float rounding.
        let dc = Vec3::from(doc.splats.sh_dc[2]);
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
        let mut hidden = doc.layers[1].clone();
        hidden.visible = false;
        let hide = SetLayer {
            name: "Hide".into(),
            index: 1,
            old: doc.layers[1].clone(),
            new: hidden,
        };
        history.execute(&mut doc, Box::new(hide));
        assert_eq!(flatten(&doc).len(), 2);
        let all = SelectionChange::select_all(&doc).unwrap();
        history.execute(&mut doc, Box::new(all));
        assert_eq!(doc.selected_indices(), [0, 1]);

        history.execute(&mut doc, Box::new(RemoveLayer::new(0)));
        assert_eq!(doc.active_layer, 1);
        assert_eq!(flatten(&doc).len(), 0);
    }

    /// Mesh formats get the exported scene; one that writes a flat mesh
    /// (PLY) flattens it, which must give what `flatten_meshes` does.
    #[test]
    fn a_flattened_export_is_the_flattened_document() {
        use crate::mesh::{Material, Mesh, Primitive};
        use std::sync::Arc;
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
    fn select_layer_combines_splats_and_faces_by_mode() {
        use crate::faces::FaceChange;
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
            (0..doc.splats.len())
                .filter(|&i| doc.is_selected(i))
                .collect()
        };
        // `history` is a parameter, not captured: a closure that captured it
        // would borrow it mutably for as long as the closure lives.
        let select = |history: &mut History, doc: &mut Document, layer, mode| {
            let command = select_layer(doc, layer, mode).expect("something changes");
            history.execute(doc, command);
        };

        select(&mut history, &mut doc, 1, SelectionMode::Set);
        assert_eq!((splats(&doc), doc.selected_face_count()), (vec![3, 4], 0));
        select(&mut history, &mut doc, 2, SelectionMode::Add);
        assert_eq!((splats(&doc), doc.selected_face_count()), (vec![3, 4], 1));
        // Set replaces faces and splats alike.
        select(&mut history, &mut doc, 0, SelectionMode::Set);
        assert_eq!(
            (splats(&doc), doc.selected_face_count()),
            (vec![0, 1, 2], 0)
        );
        select(&mut history, &mut doc, 2, SelectionMode::Set);
        assert_eq!((splats(&doc), doc.selected_face_count()), (vec![], 1));

        // Intersect keeps only the layer's part of the selection.
        let all = Batch::of(
            "all",
            [
                boxed(SelectionChange::select_all(&doc)),
                boxed(FaceChange::select_all(&doc)),
            ],
        );
        history.execute(&mut doc, all.unwrap());
        select(&mut history, &mut doc, 1, SelectionMode::Intersect);
        assert_eq!((splats(&doc), doc.selected_face_count()), (vec![3, 4], 0));
        select(&mut history, &mut doc, 1, SelectionMode::Subtract);
        assert!(splats(&doc).is_empty());
        assert!(select_layer(&doc, 1, SelectionMode::Subtract).is_none());

        // A hidden layer gets nothing; Set still clears the rest.
        select(&mut history, &mut doc, 0, SelectionMode::Set);
        doc.layers[1].visible = false;
        select(&mut history, &mut doc, 1, SelectionMode::Set);
        assert!(splats(&doc).is_empty());
        assert!(select_layer(&doc, 1, SelectionMode::Add).is_none());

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
        assert_eq!(doc.splats.len(), 2);
        assert_eq!(doc.layers.len(), 3);
        assert_eq!(doc.active_layer, 2);
        assert!(MergeLayer::new(&doc, 1, 0).is_none());

        let before = doc.layers[1]
            .mesh_scene()
            .unwrap()
            .bounds(doc.layer_matrix(1));
        let merge = MergeLayer::new(&doc, 1, 2).unwrap();
        history.execute(&mut doc, Box::new(merge));
        assert!(doc.layers[1].removed);
        let merged = doc.layers[2].mesh_scene().unwrap();
        assert_eq!(merged.nodes.len(), 2);
        // The moved node stays where it was.
        let moved = MeshScene {
            nodes: vec![merged.nodes[1].clone()],
        };
        assert_eq!(moved.bounds(doc.layer_matrix(2)), before);

        history.undo(&mut doc);
        assert_eq!(doc.layers[2].mesh_scene().unwrap().nodes.len(), 1);
        assert!(!doc.layers[1].removed);
        history.undo(&mut doc);
        history.undo(&mut doc);
        assert_eq!(doc.layers.len(), 1);
    }
}
