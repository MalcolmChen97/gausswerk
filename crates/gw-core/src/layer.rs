//! Layers: groups of splats with their own transform, visibility and color
//! adjustment, plus copying splats out of the document and merging layers.

use glam::{Mat3, Mat4, Vec3};

use crate::transform::transform_splats;
use crate::{Command, Document, SplatCloud, SplatState, Trs};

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

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub name: String,
    /// Local-to-world transform of the layer's splats.
    pub transform: Trs,
    pub visible: bool,
    pub adjust: ColorAdjust,
    /// Deleted layers stay in [`Document::layers`] so indices stay stable.
    pub removed: bool,
}

impl Layer {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            transform: Trs::IDENTITY,
            visible: true,
            adjust: ColorAdjust::IDENTITY,
            removed: false,
        }
    }

    /// Exists and is visible.
    pub fn is_shown(&self) -> bool {
        self.visible && !self.removed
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

/// Everything that is visible, flattened to one cloud for export: deleted
/// splats and hidden or removed layers are left out.
pub fn flatten(doc: &Document) -> SplatCloud {
    let indices: Vec<u32> = (0..doc.state.len() as u32)
        .filter(|&i| {
            let i = i as usize;
            let state = doc.state[i];
            !state.is_deleted() && state.0 & SplatState::HIDDEN == 0 && doc.layer(i).is_shown()
        })
        .collect();
    extract_world(doc, &indices)
}

/// Several commands as one undo step.
pub struct Batch {
    pub name: String,
    pub commands: Vec<Box<dyn Command>>,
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

/// Adds splats as a new layer (paste, duplicate, import). The new layer
/// becomes active.
pub struct AddLayer {
    name: String,
    data: SplatCloud,
    layer: Layer,
    select: bool,
    /// Filled in on apply, for revert.
    start: usize,
    old_sh_rest_count: usize,
    old_active: usize,
}

impl AddLayer {
    /// `data` is in world space (the new layer starts with no transform).
    /// With `select`, the new splats come in selected.
    pub fn new(name: impl Into<String>, data: SplatCloud, layer: Layer, select: bool) -> Self {
        Self {
            name: name.into(),
            data,
            layer,
            select,
            start: 0,
            old_sh_rest_count: 0,
            old_active: 0,
        }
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
        if self.data.sh_rest_count > doc.splats.sh_rest_count {
            doc.splats.set_sh_rest_count(self.data.sh_rest_count);
        }
        doc.splats.append(&self.data);
        let layer = doc.layers.len();
        doc.layers.push(self.layer.clone());
        let mut state = SplatState::default();
        state.set(SplatState::SELECTED, self.select);
        doc.state.resize(doc.splats.len(), state);
        doc.layer_of.resize(doc.splats.len(), layer as u16);
        doc.active_layer = layer;
        // Only the appended splats are new. (If the SH layout grew, a renderer
        // notices that on its own and uploads everything.)
        let added = self.start..doc.splats.len();
        doc.dirty.splats.mark_range(added.clone());
        doc.dirty.state.mark_range(added);
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.splats.truncate(self.start);
        doc.splats.set_sh_rest_count(self.old_sh_rest_count);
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
        doc.active_layer = self.old_active;
        // Nothing to mark: the remaining splats are unchanged, and renderers
        // notice the smaller count themselves.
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

/// Moves all splats of layer `src` into layer `dst`, baking the difference
/// in transform and color so they look the same, then removes `src`.
pub struct MergeLayer {
    src: usize,
    dst: usize,
    indices: Vec<u32>,
    /// Transform from `src`'s local space into `dst`'s.
    local: Mat4,
    color: Mat3,
    opacity: f32,
    old_active: usize,
}

impl MergeLayer {
    /// Returns `None` if `src` and `dst` are the same layer.
    pub fn new(doc: &Document, src: usize, dst: usize) -> Option<Self> {
        if src == dst {
            return None;
        }
        let (s, d) = (&doc.layers[src], &doc.layers[dst]);
        // dst's adjustment is still applied when rendering, so bake
        // dst⁻¹ · src: the merged splats then look exactly as before.
        let color = d.adjust.matrix().inverse() * s.adjust.matrix();
        Some(Self {
            src,
            dst,
            indices: (0..doc.layer_of.len() as u32)
                .filter(|&i| doc.layer_of[i as usize] as usize == src)
                .collect(),
            local: d.transform.matrix().inverse() * s.transform.matrix(),
            color,
            opacity: s.adjust.opacity / d.adjust.opacity.max(1e-3),
            old_active: doc.active_layer,
        })
    }
}

impl Command for MergeLayer {
    fn name(&self) -> &str {
        "Merge Layers"
    }

    fn apply(&mut self, doc: &mut Document) {
        bake_color(&mut doc.splats, &self.indices, self.color, self.opacity);
        transform_splats(&mut doc.splats, &self.indices, self.local);
        for &i in &self.indices {
            doc.layer_of[i as usize] = self.dst as u16;
        }
        doc.layers[self.src].removed = true;
        doc.active_layer = self.dst;
        doc.dirty.splats.mark_indices(&self.indices);
        doc.dirty.state.mark_indices(&self.indices);
    }

    fn revert(&mut self, doc: &mut Document) {
        for &i in &self.indices {
            doc.layer_of[i as usize] = self.src as u16;
        }
        transform_splats(&mut doc.splats, &self.indices, self.local.inverse());
        bake_color(
            &mut doc.splats,
            &self.indices,
            self.color.inverse(),
            1.0 / self.opacity,
        );
        doc.layers[self.src].removed = false;
        doc.active_layer = self.old_active;
        doc.dirty.splats.mark_indices(&self.indices);
        doc.dirty.state.mark_indices(&self.indices);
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
}
