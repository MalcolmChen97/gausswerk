//! Selected faces of mesh layers: the mesh counterpart of the splats'
//! selection flags, so the same tools and modes select triangles too.
//!
//! Meshes are shared and never changed in place, so the selection lives
//! next to them, in [`Document::faces`]: a bitset per primitive as a node of
//! a layer places it ([`PlacedPrimitive`]; a mesh two nodes use is selected
//! in each on its own). Edits that change geometry make new primitives, which
//! start unselected; the old entries stay, so undoing the edit brings their
//! selection back.
//!
//! Which faces a selection hits is worked out on the CPU ([`FaceStroke`]).

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat4, Vec2, Vec3};

use crate::mesh::{Id, Mesh, MeshScene, Primitive};
use crate::meshing::parallel::{parallel, thread_count};
use crate::selection::rasterize_polygon;
use crate::{
    AddLayer, Batch, Command, DepthLimit, Document, LayerContent, SelectionMode, SelectionShape,
    SetLayer,
};

/// A primitive where a node of a mesh layer places it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlacedPrimitive {
    pub layer: usize,
    pub node: usize,
    pub primitive: Id,
}

/// One placed primitive's selected triangles: bit `t % 32` of word `t / 32`
/// is set if triangle `t` is selected.
#[derive(Debug, PartialEq)]
pub struct FaceBits {
    /// New for every set, so a renderer can cache what it makes of one.
    pub id: Id,
    pub words: Vec<u32>,
}

impl FaceBits {
    fn new(words: Vec<u32>) -> Self {
        Self {
            id: Id::new(),
            words,
        }
    }

    pub fn contains(&self, triangle: usize) -> bool {
        bit(&self.words, triangle)
    }

    pub fn count(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }
}

/// Selected triangles of every mesh layer (see the module documentation).
#[derive(Clone, Debug, Default)]
pub struct FaceSelection {
    sets: HashMap<PlacedPrimitive, Arc<FaceBits>>,
}

impl FaceSelection {
    /// The selection of `key`, if any of its triangles are selected (whether
    /// or not a layer still places it).
    pub fn get(&self, key: &PlacedPrimitive) -> Option<&Arc<FaceBits>> {
        self.sets.get(key)
    }

    fn replace(
        &mut self,
        key: PlacedPrimitive,
        bits: Option<Arc<FaceBits>>,
    ) -> Option<Arc<FaceBits>> {
        match bits {
            Some(bits) => self.sets.insert(key, bits),
            None => self.sets.remove(&key),
        }
    }
}

/// A primitive as a layer places it, see [`Document::placed_primitives`].
#[derive(Clone, Copy)]
pub struct Placed<'a> {
    pub key: PlacedPrimitive,
    pub primitive: &'a Primitive,
    /// Its local-to-world transform: the layer's and the nodes'.
    pub matrix: Mat4,
}

impl Document {
    /// The primitives of the visible nodes of shown mesh layers: the faces
    /// that can be selected.
    pub fn placed_primitives(&self) -> Vec<Placed<'_>> {
        let mut out = Vec::new();
        for (layer, l) in self.layers.iter().enumerate() {
            let Some(scene) = l.mesh_scene().filter(|_| l.is_shown()) else {
                continue;
            };
            let model = self.layer_matrix(layer);
            for (node, (n, r)) in scene.nodes.iter().zip(scene.resolve()).enumerate() {
                let Some(mesh) = n.mesh.as_ref().filter(|_| r.visible) else {
                    continue;
                };
                for p in &mesh.primitives {
                    out.push(Placed {
                        key: PlacedPrimitive {
                            layer,
                            node,
                            primitive: p.id,
                        },
                        primitive: p,
                        matrix: model * r.matrix,
                    });
                }
            }
        }
        out
    }

    /// The placed primitives with selected faces, and their selection.
    pub fn selected_faces(&self) -> Vec<(Placed<'_>, &Arc<FaceBits>)> {
        self.placed_primitives()
            .into_iter()
            .filter_map(|p| Some((p, self.faces.get(&p.key)?)))
            .collect()
    }

    pub fn selected_face_count(&self) -> usize {
        self.selected_faces().iter().map(|(_, b)| b.count()).sum()
    }
}

/// Hit triangles per placed primitive, as bitsets like [`FaceBits::words`].
pub type FaceHits = HashMap<PlacedPrimitive, Vec<u32>>;

/// Changes which faces are selected. Swapping is its own inverse, so apply
/// and revert are the same operation.
pub struct FaceSelectionChange {
    name: String,
    changes: Vec<(PlacedPrimitive, Option<Arc<FaceBits>>)>,
}

impl FaceSelectionChange {
    /// Gives each placed primitive the selection `new_words(placed, old)`
    /// makes of its current one (one bit per triangle, as in
    /// [`FaceBits::words`]). Returns `None` if nothing changes.
    pub fn from_fn(
        name: impl Into<String>,
        doc: &Document,
        new_words: impl Fn(&Placed<'_>, &[u32]) -> Vec<u32>,
    ) -> Option<Self> {
        let mut changes = Vec::new();
        for placed in doc.placed_primitives() {
            let triangles = placed.primitive.triangle_count();
            let none = vec![0; triangles.div_ceil(32)];
            let old = doc.faces.get(&placed.key).map_or(&none, |b| &b.words);
            let mut words = new_words(&placed, old);
            words.resize(none.len(), 0);
            if triangles % 32 != 0
                && let Some(last) = words.last_mut()
            {
                *last &= (1 << (triangles % 32)) - 1;
            }
            if words != *old {
                let bits = words.iter().any(|&w| w != 0);
                changes.push((placed.key, bits.then(|| Arc::new(FaceBits::new(words)))));
            }
        }
        (!changes.is_empty()).then(|| Self {
            name: name.into(),
            changes,
        })
    }

    /// Combines `hits` with the current selection using `mode`.
    pub fn from_hits(
        name: impl Into<String>,
        doc: &Document,
        hits: &FaceHits,
        mode: SelectionMode,
    ) -> Option<Self> {
        Self::from_fn(name, doc, |placed, old| {
            let hit = hits.get(&placed.key);
            old.iter()
                .enumerate()
                .map(|(i, &s)| mode.combine_bits(s, hit.and_then(|h| h.get(i)).map_or(0, |&h| h)))
                .collect()
        })
    }

    pub fn select_all(doc: &Document) -> Option<Self> {
        Self::from_fn("Select All", doc, |_, old| vec![!0; old.len()])
    }

    pub fn select_none(doc: &Document) -> Option<Self> {
        Self::from_fn("Select None", doc, |_, old| vec![0; old.len()])
    }

    pub fn invert(doc: &Document) -> Option<Self> {
        Self::from_fn("Invert Selection", doc, |_, old| {
            old.iter().map(|w| !w).collect()
        })
    }

    fn swap(&mut self, doc: &mut Document) {
        for (key, bits) in &mut self.changes {
            *bits = doc.faces.replace(*key, bits.take());
        }
    }
}

impl Command for FaceSelectionChange {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.swap(doc);
    }

    fn revert(&mut self, doc: &mut Document) {
        self.swap(doc);
    }
}

/// Mesh layer `layer`'s scene split into its unselected faces and its
/// selected ones; `None` if none are selected. Meshes without selected
/// faces stay shared with the layer's scene (in the first part).
fn split_layer(doc: &Document, layer: usize) -> Option<(MeshScene, MeshScene)> {
    let scene = doc.layers.get(layer)?.mesh_scene()?;
    let selected: HashMap<(usize, Id), &FaceBits> = doc
        .selected_faces()
        .into_iter()
        .filter(|(p, _)| p.key.layer == layer)
        .map(|(p, bits)| ((p.key.node, p.key.primitive), bits.as_ref()))
        .collect();
    if selected.is_empty() {
        return None;
    }
    let mut rest = scene.clone();
    let mut part = scene.clone();
    for (n, node) in scene.nodes.iter().enumerate() {
        let Some(mesh) = &node.mesh else {
            continue;
        };
        if !mesh
            .primitives
            .iter()
            .any(|p| selected.contains_key(&(n, p.id)))
        {
            part.nodes[n].mesh = None;
            continue;
        }
        let (mut kept, mut taken) = (Vec::new(), Vec::new());
        for p in &mesh.primitives {
            let Some(bits) = selected.get(&(n, p.id)) else {
                kept.push(p.clone());
                continue;
            };
            let chosen: Vec<bool> = (0..p.triangle_count()).map(|t| bits.contains(t)).collect();
            let others: Vec<bool> = chosen.iter().map(|c| !c).collect();
            taken.extend(p.subset(&chosen));
            kept.extend(p.subset(&others));
        }
        let mesh_of = |primitives: Vec<Primitive>| {
            (!primitives.is_empty()).then(|| Arc::new(Mesh::new(mesh.name.clone(), primitives)))
        };
        rest.nodes[n].mesh = mesh_of(kept);
        part.nodes[n].mesh = mesh_of(taken);
    }
    Some((rest, part))
}

/// Removes the selected faces from their layers' meshes; `None` if no face
/// is selected.
pub fn delete_selected_faces(doc: &Document) -> Option<Batch> {
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for (index, layer) in doc.layers.iter().enumerate() {
        let Some((rest, _)) = split_layer(doc, index) else {
            continue;
        };
        let mut new = layer.clone();
        new.content = LayerContent::Mesh(rest);
        commands.push(Box::new(SetLayer {
            name: "Delete Faces".into(),
            index,
            old: layer.clone(),
            new,
        }));
    }
    (!commands.is_empty()).then(|| Batch {
        name: "Delete Faces".into(),
        commands,
    })
}

/// Moves the selected faces of each mesh layer to a new layer of their own
/// ("<name> part", with the same transform and settings); `None` if no
/// face is selected.
pub fn split_off_selected_faces(doc: &Document) -> Option<Batch> {
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for (index, layer) in doc.layers.iter().enumerate() {
        let Some((rest, part)) = split_layer(doc, index) else {
            continue;
        };
        let mut new = layer.clone();
        new.content = LayerContent::Mesh(rest);
        commands.push(Box::new(SetLayer {
            name: "Split Off".into(),
            index,
            old: layer.clone(),
            new,
        }));
        let mut split = layer.clone();
        split.name = format!("{} part", layer.name);
        split.content = LayerContent::Mesh(part);
        commands.push(Box::new(AddLayer::mesh("Split Off", split)));
    }
    (!commands.is_empty()).then(|| Batch {
        name: "Split Off Selected Faces".into(),
        commands,
    })
}

/// The vertex indices of the triangles of `primitive` that `words` marks
/// (one bit per triangle), for drawing them.
pub fn marked_indices(primitive: &Primitive, words: &[u32]) -> Vec<u32> {
    let triangles = primitive.indices.as_chunks::<3>().0;
    let mut out = Vec::new();
    for (w, &word) in words.iter().enumerate() {
        let mut rest = word;
        while rest != 0 {
            let t = w * 32 + rest.trailing_zeros() as usize;
            rest &= rest - 1;
            if let Some(tri) = triangles.get(t) {
                out.extend_from_slice(tri);
            }
        }
    }
    out
}

const NO_FACE: u32 = u32::MAX;

/// Which faces a selection stroke hits, worked out on the CPU from the
/// camera the stroke is made with:
///
/// - A face is hit if its centroid is inside the shape (and, with the Range
///   depth limit, in that range).
/// - With the Surface limit, only faces seen are: a face is hit if the shape
///   covers a pixel where it's the nearest face.
/// - A click (a box of no size) hits the face seen under it.
///
/// Attribute filters select splats only.
pub struct FaceStroke {
    view_proj: Mat4,
    size: [usize; 2],
    primitives: Vec<StrokePrimitive>,
    /// The nearest face per pixel, made when first needed.
    seen: Option<Vec<u32>>,
}

struct StrokePrimitive {
    key: PlacedPrimitive,
    /// The index of its first triangle among all the stroke's triangles.
    first: u32,
    /// Each triangle's centroid in viewport pixels, and its view depth
    /// (`NAN` behind a perspective camera).
    centroids: Vec<Vec3>,
    hits: Vec<u32>,
}

/// A selection shape as a test of viewport points.
enum Region {
    Rect {
        min: Vec2,
        max: Vec2,
    },
    Capsule {
        a: Vec2,
        b: Vec2,
        radius: f32,
    },
    /// One byte per pixel, 1 inside.
    Mask(Vec<u8>),
    Nothing,
}

impl FaceStroke {
    /// For the faces `doc` places, seen through `view` and `proj` in a
    /// viewport of `viewport_px` pixels.
    pub fn new(doc: &Document, view: Mat4, proj: Mat4, viewport_px: [f32; 2]) -> Self {
        let view_proj = proj * view;
        let size = viewport_px.map(|v| (v.round() as usize).max(1));
        let mut first = 0;
        let primitives = doc
            .placed_primitives()
            .iter()
            .map(|placed| {
                let p = placed.primitive;
                let to_clip = view_proj * placed.matrix;
                let to_view = view * placed.matrix;
                let centroids = p
                    .indices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|t| {
                        let c = t
                            .iter()
                            .map(|&i| Vec3::from(p.positions[i as usize]))
                            .sum::<Vec3>()
                            / 3.0;
                        let [x, y] = to_pixels(to_clip, c, size);
                        let depth = -to_view.transform_point3(c).z;
                        Vec3::new(x, y, depth)
                    })
                    .collect::<Vec<_>>();
                let triangles = centroids.len();
                let primitive = StrokePrimitive {
                    key: placed.key,
                    first,
                    centroids,
                    hits: vec![0; triangles.div_ceil(32)],
                };
                first += triangles as u32;
                primitive
            })
            .collect();
        Self {
            view_proj,
            size,
            primitives,
            seen: None,
        }
    }

    /// Adds the faces `shape` hits (after clearing earlier hits, with `begin`).
    pub fn step(&mut self, doc: &Document, shape: &SelectionShape, depth: DepthLimit, begin: bool) {
        if begin {
            for p in &mut self.primitives {
                p.hits.fill(0);
            }
        }
        let [w, h] = self.size;
        let region = match shape {
            SelectionShape::Rect { min, max } => {
                let (min, max) = (Vec2::from(*min), Vec2::from(*max));
                let size = max - min;
                if size.x * size.y < 1.0 {
                    // A click: the face under it.
                    if let Some(face) = self.seen_at(doc, min) {
                        self.hit(face);
                    }
                    return;
                }
                Region::Rect { min, max }
            }
            SelectionShape::Capsule { a, b, radius } => Region::Capsule {
                a: (*a).into(),
                b: (*b).into(),
                radius: *radius,
            },
            SelectionShape::Lasso(points) => {
                Region::Mask(rasterize_polygon(points, w as u32, h as u32).0)
            }
            SelectionShape::Attributes(_) => Region::Nothing,
        };
        if matches!(region, Region::Nothing) {
            return;
        }
        if let DepthLimit::Surface { .. } = depth {
            // Every pixel the shape covers hits the face seen there.
            let (x0, y0, x1, y1) = region.pixels([w, h]);
            let seen = self.seen(doc);
            let faces: Vec<u32> = (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                .filter_map(|(x, y)| {
                    let face = seen[y * w + x];
                    let center = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    (face != NO_FACE && region.contains(center, w)).then_some(face)
                })
                .collect();
            faces.into_iter().for_each(|f| self.hit(f));
            return;
        }
        let range = match depth {
            DepthLimit::Range { near, far } => near..=far,
            _ => f32::NEG_INFINITY..=f32::INFINITY,
        };
        for p in &mut self.primitives {
            for (t, c) in p.centroids.iter().enumerate() {
                // NAN (behind the camera) is in no range.
                if range.contains(&c.z) && region.contains(c.truncate(), w) {
                    p.hits[t / 32] |= 1 << (t % 32);
                }
            }
        }
    }

    /// The hits so far.
    pub fn hits(&self) -> FaceHits {
        self.primitives
            .iter()
            .filter(|p| p.hits.iter().any(|&w| w != 0))
            .map(|p| (p.key, p.hits.clone()))
            .collect()
    }

    /// The selection the hits so far would make with `mode`: per placed
    /// primitive with selected faces, its bits.
    pub fn preview(&self, doc: &Document, mode: SelectionMode) -> Vec<(PlacedPrimitive, Vec<u32>)> {
        self.primitives
            .iter()
            .filter_map(|p| {
                let old = doc.faces.get(&p.key);
                let words: Vec<u32> = p
                    .hits
                    .iter()
                    .enumerate()
                    .map(|(i, &h)| {
                        let s = old.and_then(|b| b.words.get(i)).map_or(0, |&s| s);
                        mode.combine_bits(s, h)
                    })
                    .collect();
                words.iter().any(|&w| w != 0).then_some((p.key, words))
            })
            .collect()
    }

    fn hit(&mut self, face: u32) {
        let at = self.primitives.partition_point(|p| p.first <= face) - 1;
        let p = &mut self.primitives[at];
        let t = (face - p.first) as usize;
        p.hits[t / 32] |= 1 << (t % 32);
    }

    fn seen_at(&mut self, doc: &Document, point: Vec2) -> Option<u32> {
        let [w, h] = self.size;
        let (x, y) = (point.x.floor(), point.y.floor());
        if x < 0.0 || y < 0.0 || x >= w as f32 || y >= h as f32 {
            return None;
        }
        let face = self.seen(doc)[y as usize * w + x as usize];
        (face != NO_FACE).then_some(face)
    }

    /// The nearest face per pixel (rows top to bottom), by its index among
    /// the stroke's triangles.
    fn seen(&mut self, doc: &Document) -> &[u32] {
        if self.seen.is_none() {
            let seen = render_faces(doc, self.view_proj, self.size);
            self.seen = Some(seen);
        }
        self.seen.as_deref().unwrap_or_default()
    }
}

impl Region {
    /// The pixels (first and past-the-last column and row) of a viewport of
    /// `size` it can cover.
    fn pixels(&self, size: [usize; 2]) -> (usize, usize, usize, usize) {
        let (min, max) = match self {
            Self::Rect { min, max } => (*min, *max),
            Self::Capsule { a, b, radius } => (a.min(*b) - *radius, a.max(*b) + *radius),
            Self::Mask(_) => (Vec2::ZERO, Vec2::new(size[0] as f32, size[1] as f32)),
            Self::Nothing => (Vec2::ZERO, Vec2::ZERO),
        };
        let clamp = |v: f32, n: usize| (v.max(0.0) as usize).min(n);
        (
            clamp(min.x.floor(), size[0]),
            clamp(min.y.floor(), size[1]),
            clamp(max.x.ceil(), size[0]),
            clamp(max.y.ceil(), size[1]),
        )
    }

    /// Whether viewport point `p` is inside; `width`: the viewport's, for masks.
    fn contains(&self, p: Vec2, width: usize) -> bool {
        match self {
            Self::Rect { min, max } => p.cmpge(*min).all() && p.cmple(*max).all(),
            Self::Capsule { a, b, radius } => {
                let ab = *b - *a;
                let t = if ab.length_squared() > 0.0 {
                    ((p - *a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                p.distance_squared(*a + ab * t) <= radius * radius
            }
            Self::Mask(mask) => {
                // Also false for NAN (behind the camera).
                if !(p.x >= 0.0 && p.y >= 0.0) {
                    return false;
                }
                let (x, y) = (p.x as usize, p.y as usize);
                x < width && mask.get(y * width + x).is_some_and(|&m| m != 0)
            }
            Self::Nothing => false,
        }
    }
}

/// `point` (in the space `to_clip` maps from) in viewport pixels; NAN if
/// it's behind a perspective camera.
fn to_pixels(to_clip: Mat4, point: Vec3, size: [usize; 2]) -> [f32; 2] {
    let clip = to_clip * point.extend(1.0);
    if clip.w <= 0.0 {
        return [f32::NAN; 2];
    }
    let ndc = clip.truncate() / clip.w;
    [
        (ndc.x * 0.5 + 0.5) * size[0] as f32,
        (0.5 - ndc.y * 0.5) * size[1] as f32,
    ]
}

/// Draws the faces `doc` places through `view_proj` into a `size` image of
/// the nearest face's index (in [`Document::placed_primitives`] order) per
/// pixel. Faces too small to cover a pixel center are drawn as a point at
/// their centroid, so they can still be picked. Faces reaching behind a
/// perspective camera are left out.
fn render_faces(doc: &Document, view_proj: Mat4, size: [usize; 2]) -> Vec<u32> {
    let [w, h] = size;
    // Every vertex in pixels, with its depth (0 at the near plane, 1 at the
    // far one: it's linear across a triangle on screen).
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for placed in doc.placed_primitives() {
        let p = placed.primitive;
        let to_clip = view_proj * placed.matrix;
        let base = vertices.len() as u32;
        vertices.extend(p.positions.iter().map(|&v| {
            let clip = to_clip * Vec3::from(v).extend(1.0);
            if clip.w <= 0.0 {
                return Vec3::NAN;
            }
            let ndc = clip.truncate() / clip.w;
            Vec3::new(
                (ndc.x * 0.5 + 0.5) * w as f32,
                (0.5 - ndc.y * 0.5) * h as f32,
                ndc.z,
            )
        }));
        triangles.extend(
            p.indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|t| t.map(|i| base + i)),
        );
    }
    // Bands of rows, one worker each.
    let rows = h.div_ceil(thread_count() * 2).max(1);
    let mut bands: Vec<Band> = (0..h)
        .step_by(rows)
        .map(|y0| Band::new(y0, (y0 + rows).min(h), w))
        .collect();
    let _ = parallel(&mut bands, |band| {
        for (id, t) in triangles.iter().enumerate() {
            let [a, b, c] = t.map(|i| vertices[i as usize]);
            if !(a.is_finite() && b.is_finite() && c.is_finite()) {
                continue;
            }
            band.triangle(id as u32, a, b, c);
        }
        Ok(())
    });
    bands.into_iter().flat_map(|b| b.ids).collect()
}

/// Rows `y0..y1` of a face image: depth and face per pixel.
struct Band {
    y0: usize,
    y1: usize,
    width: usize,
    depth: Vec<f32>,
    ids: Vec<u32>,
}

impl Band {
    fn new(y0: usize, y1: usize, width: usize) -> Self {
        let n = (y1 - y0) * width;
        Self {
            y0,
            y1,
            width,
            depth: vec![f32::INFINITY; n],
            ids: vec![NO_FACE; n],
        }
    }

    fn triangle(&mut self, id: u32, a: Vec3, b: Vec3, c: Vec3) {
        let lo = a.min(b).min(c);
        let hi = a.max(b).max(c);
        if hi.y < self.y0 as f32 - 1.0 || lo.y > self.y1 as f32 + 1.0 {
            return;
        }
        let edge = |a: Vec3, b: Vec3, p: Vec2| (b - a).truncate().perp_dot(p - a.truncate());
        let area = edge(a, b, c.truncate());
        let last_x = self.width as f32 - 1.0;
        let mut covered = false;
        if area.abs() > 1e-12 {
            // The pixel centers (x + ½, y + ½) in the triangle's box.
            let x0 = (lo.x - 0.5).ceil().max(0.0);
            let x1 = (hi.x - 0.5).floor().min(last_x);
            let y0 = (lo.y - 0.5).ceil().max(self.y0 as f32);
            let y1 = (hi.y - 0.5).floor().min(self.y1 as f32 - 1.0);
            let inv = 1.0 / area;
            let mut y = y0;
            while y <= y1 {
                let mut x = x0;
                while x <= x1 {
                    let p = Vec2::new(x + 0.5, y + 0.5);
                    // Barycentric weights; all ≥ 0 inside, whichever way
                    // the triangle winds.
                    let wa = edge(b, c, p) * inv;
                    let wb = edge(c, a, p) * inv;
                    let wc = 1.0 - wa - wb;
                    if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
                        covered = true;
                        self.test(x as usize, y as usize, wa * a.z + wb * b.z + wc * c.z, id);
                    }
                    x += 1.0;
                }
                y += 1.0;
            }
        }
        if !covered {
            // Smaller than a pixel, or seen edge on: a point at its centroid.
            let m = (a + b + c) / 3.0;
            let (x, y) = (m.x.floor(), m.y.floor());
            if x >= 0.0 && x <= last_x && y >= self.y0 as f32 && y < self.y1 as f32 {
                self.test(x as usize, y as usize, m.z, id);
            }
        }
    }

    fn test(&mut self, x: usize, y: usize, depth: f32, id: u32) {
        let i = (y - self.y0) * self.width + x;
        if depth < self.depth[i] {
            self.depth[i] = depth;
            self.ids[i] = id;
        }
    }
}

fn bit(words: &[u32], i: usize) -> bool {
    words.get(i / 32).is_some_and(|w| w & (1 << (i % 32)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{Material, MeshNode};
    use crate::{History, Layer};
    use glam::camera::rh::{proj, view};

    /// A `n` × `n` grid of quads (2 triangles each) on the plane z = `z`,
    /// spanning -1..1 in x and y, facing +z.
    fn grid(n: usize, z: f32) -> Primitive {
        let mut positions = Vec::new();
        for j in 0..=n {
            for i in 0..=n {
                let s = |k: usize| k as f32 / n as f32 * 2.0 - 1.0;
                positions.push([s(i), s(j), z]);
            }
        }
        let mut indices = Vec::new();
        let at = |i: usize, j: usize| (j * (n + 1) + i) as u32;
        for j in 0..n {
            for i in 0..n {
                let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
                indices.extend([a, b, c, a, c, d]);
            }
        }
        Primitive::new(positions, None, indices, Arc::new(Material::default()))
    }

    /// A mesh layer with a node per primitive.
    fn doc(primitives: Vec<Primitive>) -> Document {
        let mut scene = MeshScene::default();
        for (i, p) in primitives.into_iter().enumerate() {
            let mut node = MeshNode::new(format!("node {i}"), None, Mat4::IDENTITY);
            node.mesh = Some(Arc::new(Mesh::new("mesh", vec![p])));
            scene.nodes.push(node);
        }
        Document::with_layer(Layer::mesh("mesh", scene))
    }

    /// Looking down -z from z = 5 at a 100 × 100 pixel viewport.
    fn camera() -> (Mat4, Mat4, [f32; 2]) {
        let view = view::look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = proj::directx::perspective(0.6, 1.0, 0.1, 100.0);
        (view, proj, [100.0, 100.0])
    }

    fn stroke(doc: &Document) -> FaceStroke {
        let (view, proj, size) = camera();
        FaceStroke::new(doc, view, proj, size)
    }

    fn count(hits: &FaceHits) -> usize {
        hits.values()
            .flatten()
            .map(|w| w.count_ones() as usize)
            .sum()
    }

    fn run(history: &mut History, doc: &mut Document, command: Option<impl Command + 'static>) {
        history.execute(doc, Box::new(command.expect("something changes")));
    }

    #[test]
    fn modes_combine_and_undo() {
        let mut doc = doc(vec![grid(4, 0.0)]);
        let key = doc.placed_primitives()[0].key;
        let h = &mut History::default();
        let hits = |ts: &[usize]| {
            let mut words = vec![0u32; 1];
            for &t in ts {
                words[t / 32] |= 1 << (t % 32);
            }
            FaceHits::from([(key, words)])
        };
        let change = FaceSelectionChange::from_hits("t", &doc, &hits(&[1, 2]), SelectionMode::Set);
        run(h, &mut doc, change);
        let change = FaceSelectionChange::from_hits("t", &doc, &hits(&[2, 5]), SelectionMode::Add);
        run(h, &mut doc, change);
        assert_eq!(doc.selected_face_count(), 3);
        let change =
            FaceSelectionChange::from_hits("t", &doc, &hits(&[1]), SelectionMode::Subtract);
        run(h, &mut doc, change);
        let selected = doc.faces.get(&key).unwrap();
        assert!(!selected.contains(1) && selected.contains(2) && selected.contains(5));
        // 32 triangles: inverting leaves no stray bits past the last.
        let invert = FaceSelectionChange::invert(&doc);
        run(h, &mut doc, invert);
        assert_eq!(doc.selected_face_count(), 30);
        let none = FaceSelectionChange::select_none(&doc);
        run(h, &mut doc, none);
        assert!(doc.faces.get(&key).is_none());
        assert!(FaceSelectionChange::select_none(&doc).is_none());
        h.undo(&mut doc);
        h.undo(&mut doc);
        assert_eq!(doc.selected_face_count(), 2);
        h.undo(&mut doc);
        assert_eq!(doc.selected_face_count(), 3);
    }

    #[test]
    fn a_mesh_placed_twice_is_selected_in_each_place() {
        let mut doc = doc(vec![grid(2, 0.0)]);
        let LayerContent::Mesh(scene) = &mut doc.layers[0].content else {
            unreachable!()
        };
        let mut twin = scene.nodes[0].clone();
        twin.local = Mat4::from_translation(Vec3::X * 3.0);
        scene.nodes.push(twin);
        let placed: Vec<_> = doc.placed_primitives().iter().map(|p| p.key).collect();
        assert_eq!(placed.len(), 2);
        let hits = FaceHits::from([(placed[1], vec![0b11])]);
        let change = FaceSelectionChange::from_hits("t", &doc, &hits, SelectionMode::Set).unwrap();
        History::default().execute(&mut doc, Box::new(change));
        assert!(doc.faces.get(&placed[0]).is_none());
        assert_eq!(doc.selected_face_count(), 2);
    }

    #[test]
    fn delete_and_split_off_keep_the_rest() {
        let mut doc = doc(vec![grid(4, 0.0), grid(2, 1.0)]);
        let h = &mut History::default();
        let key = doc.placed_primitives()[0].key;
        let hits = FaceHits::from([(key, vec![0xff])]);
        let change = FaceSelectionChange::from_hits("t", &doc, &hits, SelectionMode::Set);
        run(h, &mut doc, change);
        let untouched = doc.layers[0].mesh_scene().unwrap().nodes[1].mesh.clone();

        let split = split_off_selected_faces(&doc);
        run(h, &mut doc, split);
        let triangles =
            |doc: &Document, l: usize| doc.layers[l].mesh_scene().unwrap().stats().triangles;
        assert_eq!(doc.layers.len(), 2);
        assert_eq!((triangles(&doc, 0), triangles(&doc, 1)), (24 + 8, 8));
        assert_eq!(doc.layers[1].name, "mesh part");
        // The node without selected faces still shares its mesh.
        let rest = doc.layers[0].mesh_scene().unwrap();
        assert!(Arc::ptr_eq(
            rest.nodes[1].mesh.as_ref().unwrap(),
            untouched.as_ref().unwrap()
        ));
        // The new faces start unselected.
        assert_eq!(doc.selected_face_count(), 0);

        // Undo brings the selection back with the faces.
        h.undo(&mut doc);
        assert_eq!(doc.selected_face_count(), 8);
        let delete = delete_selected_faces(&doc);
        run(h, &mut doc, delete);
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(triangles(&doc, 0), 24 + 8);
    }

    #[test]
    fn strokes_hit_by_centroid_or_by_what_is_seen() {
        // Two grids, one in front of the other, seen from the front.
        let doc = doc(vec![grid(8, 0.0), grid(8, 1.0)]);
        let [back, front] = [0, 1].map(|i| doc.placed_primitives()[i].key);
        let left_half = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [50.0, 100.0],
        };

        // Off: both grids' left halves.
        let mut s = stroke(&doc);
        s.step(&doc, &left_half, DepthLimit::Off, true);
        let hits = s.hits();
        assert_eq!(count(&hits), 2 * 64);
        assert_eq!(hits[&back].iter().map(|w| w.count_ones()).sum::<u32>(), 64);

        // Range: the front one only (at 4 from the camera; the back one at 5).
        s.step(
            &doc,
            &left_half,
            DepthLimit::Range {
                near: 3.5,
                far: 4.5,
            },
            true,
        );
        let hits = s.hits();
        assert_eq!((count(&hits), hits.contains_key(&front)), (64, true));

        // Surface: the front grid, nearer and so bigger on screen, hides
        // the back one.
        s.step(&doc, &left_half, DepthLimit::SURFACE, true);
        let hits = s.hits();
        assert!(hits.contains_key(&front) && !hits.contains_key(&back));

        // A click: the face under it.
        let click = SelectionShape::Rect {
            min: [50.5, 50.5],
            max: [50.5, 50.5],
        };
        s.step(&doc, &click, DepthLimit::Off, true);
        let hits = s.hits();
        assert_eq!((count(&hits), hits.contains_key(&front)), (1, true));

        // A brush adds up over steps.
        let dab = |x: f32| SelectionShape::Capsule {
            a: [x, 50.0],
            b: [x, 50.0],
            radius: 2.0,
        };
        s.step(&doc, &dab(30.0), DepthLimit::SURFACE, true);
        let one = count(&s.hits());
        s.step(&doc, &dab(70.0), DepthLimit::SURFACE, false);
        assert!(one > 0 && count(&s.hits()) > one);

        // A lasso around everything.
        let lasso = SelectionShape::Lasso(Arc::from(
            [[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]].as_slice(),
        ));
        s.step(&doc, &lasso, DepthLimit::Off, true);
        assert_eq!(count(&s.hits()), 2 * 128);
    }

    #[test]
    fn previews_show_the_selection_a_stroke_makes() {
        let doc = doc(vec![grid(2, 0.0)]);
        let mut s = stroke(&doc);
        let all = SelectionShape::Rect {
            min: [0.0, 0.0],
            max: [100.0, 100.0],
        };
        s.step(&doc, &all, DepthLimit::Off, true);
        let preview = s.preview(&doc, SelectionMode::Set);
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].1, [0xff]);
        assert!(s.preview(&doc, SelectionMode::Subtract).is_empty());
        let indices = marked_indices(doc.placed_primitives()[0].primitive, &[0b10]);
        assert_eq!(indices.len(), 3);
    }
}
