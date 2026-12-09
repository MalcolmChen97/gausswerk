//! Triangle meshes with PBR materials (glTF's metallic-roughness model),
//! organized as a node hierarchy. A mesh layer holds one [`MeshScene`].
//!
//! Geometry, materials and textures are shared through `Arc`s, so cloning a
//! scene (as undo commands do) copies only the small node list. Each of them
//! has a unique [`Id`], which renderers use to cache their GPU copies.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{Mat3, Mat4, Vec3};

/// A unique id for geometry, materials and textures. Ids are never reused,
/// so a cache keyed by them can't mistake new data for old.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub u64);

impl Id {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for Id {
    fn default() -> Self {
        Self::new()
    }
}

/// An RGBA8 image. Whether it holds sRGB color or linear data depends on how
/// a material uses it.
pub struct Texture {
    pub id: Id,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// `width * height` RGBA pixels, rows top to bottom.
    pub pixels: Vec<u8>,
}

impl Texture {
    pub fn new(name: impl Into<String>, width: u32, height: u32, pixels: Vec<u8>) -> Self {
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
        Self {
            id: Id::new(),
            name: name.into(),
            width,
            height,
            pixels,
        }
    }
}

impl std::fmt::Debug for Texture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Texture({:?}, {}×{})",
            self.name, self.width, self.height
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Wrap {
    #[default]
    Repeat,
    MirroredRepeat,
    ClampToEdge,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Filter {
    Nearest,
    #[default]
    Linear,
}

/// How a texture is sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sampler {
    pub wrap_u: Wrap,
    pub wrap_v: Wrap,
    pub mag: Filter,
    pub min: Filter,
    /// Filter between mip levels (trilinear) rather than picking the nearest.
    pub mip: Filter,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            wrap_u: Wrap::Repeat,
            wrap_v: Wrap::Repeat,
            mag: Filter::Linear,
            min: Filter::Linear,
            mip: Filter::Linear,
        }
    }
}

/// A material's use of a texture.
#[derive(Clone, Debug)]
pub struct TextureRef {
    pub texture: Arc<Texture>,
    pub sampler: Sampler,
    /// Which texture-coordinate set to use (0 or 1).
    pub uv_set: u32,
    /// Maps texture coordinates: `uv' = transform · (u, v, 1)` (from glTF's
    /// `KHR_texture_transform`). Columns of a 2×3 matrix.
    pub transform: [[f32; 2]; 3],
}

impl TextureRef {
    pub const IDENTITY_TRANSFORM: [[f32; 2]; 3] = [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]];

    pub fn new(texture: Arc<Texture>) -> Self {
        Self {
            texture,
            sampler: Sampler::default(),
            uv_set: 0,
            transform: Self::IDENTITY_TRANSFORM,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AlphaMode {
    #[default]
    Opaque,
    /// Fully opaque where alpha ≥ the cutoff, else fully transparent.
    Mask(f32),
    /// Blended over what's behind.
    Blend,
}

/// A glTF-style metallic-roughness PBR material. Colors are linear RGB.
#[derive(Clone, Debug)]
pub struct Material {
    pub id: Id,
    pub name: String,
    /// Linear RGBA, multiplied with the base color texture and vertex colors.
    pub base_color: [f32; 4],
    pub base_color_texture: Option<TextureRef>,
    pub metallic: f32,
    pub roughness: f32,
    /// Roughness in G, metalness in B.
    pub metallic_roughness_texture: Option<TextureRef>,
    pub normal_texture: Option<TextureRef>,
    pub normal_scale: f32,
    /// Ambient occlusion in R.
    pub occlusion_texture: Option<TextureRef>,
    pub occlusion_strength: f32,
    /// Linear RGB, any emissive strength already multiplied in.
    pub emissive: [f32; 3],
    pub emissive_texture: Option<TextureRef>,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    /// Shown with its base color only, without lighting.
    pub unlit: bool,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            id: Id::new(),
            name: String::new(),
            base_color: [1.0; 4],
            base_color_texture: None,
            metallic: 0.0,
            roughness: 0.5,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: 1.0,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            emissive: [0.0; 3],
            emissive_texture: None,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
        }
    }
}

impl Material {
    /// Every texture the material uses, with whether it holds sRGB color.
    pub fn textures(&self) -> impl Iterator<Item = (&TextureRef, bool)> {
        [
            (&self.base_color_texture, true),
            (&self.metallic_roughness_texture, false),
            (&self.normal_texture, false),
            (&self.occlusion_texture, false),
            (&self.emissive_texture, true),
        ]
        .into_iter()
        .filter_map(|(t, srgb)| Some((t.as_ref()?, srgb)))
    }
}

/// Indexed triangles with one material.
#[derive(Clone)]
pub struct Primitive {
    pub id: Id,
    pub positions: Vec<[f32; 3]>,
    /// Unit vertex normals (computed from the faces if a file has none).
    pub normals: Vec<[f32; 3]>,
    /// Texture coordinates, sets 0 and 1.
    pub uvs: [Option<Vec<[f32; 2]>>; 2],
    /// Linear RGBA vertex colors.
    pub colors: Option<Vec<[f32; 4]>>,
    /// Tangents with the bitangent sign in w. Without them, shaders derive
    /// a tangent frame from screen-space derivatives.
    pub tangents: Option<Vec<[f32; 4]>>,
    /// Three per triangle.
    pub indices: Vec<u32>,
    pub material: Arc<Material>,
    /// Bounding box of `positions`.
    pub min: Vec3,
    pub max: Vec3,
}

impl Primitive {
    /// A primitive with the given triangles. Missing normals are computed;
    /// indices out of range are dropped.
    pub fn new(
        positions: Vec<[f32; 3]>,
        normals: Option<Vec<[f32; 3]>>,
        mut indices: Vec<u32>,
        material: Arc<Material>,
    ) -> Self {
        let n = positions.len() as u32;
        indices.truncate(indices.len() / 3 * 3);
        if indices.iter().any(|&i| i >= n) {
            indices = indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|t| t.iter().all(|&i| i < n))
                .flatten()
                .copied()
                .collect();
        }
        let normals = match normals {
            Some(normals) if normals.len() == positions.len() => normals,
            _ => smooth_normals(&positions, &indices),
        };
        let (min, max) = positions
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(min, max), &p| {
                (min.min(p.into()), max.max(p.into()))
            });
        Self {
            id: Id::new(),
            positions,
            normals,
            uvs: [None, None],
            colors: None,
            tangents: None,
            indices,
            material,
            min,
            max,
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// The triangles `keep` marks (one entry per triangle) with only the
    /// vertices they use, all their attributes kept; `None` if none are.
    pub fn subset(&self, keep: &[bool]) -> Option<Primitive> {
        self.subset_with_vertices(keep).map(|(p, _)| p)
    }

    /// [`Primitive::subset`], and for each of its vertices the one of
    /// `self` it copies.
    pub fn subset_with_vertices(&self, keep: &[bool]) -> Option<(Primitive, Vec<usize>)> {
        const UNUSED: u32 = u32::MAX;
        let mut remap = vec![UNUSED; self.positions.len()];
        let mut used = Vec::new();
        let mut indices = Vec::new();
        for (t, _) in self
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .zip(keep)
            .filter(|(_, k)| **k)
        {
            for &i in t {
                let new = &mut remap[i as usize];
                if *new == UNUSED {
                    *new = used.len() as u32;
                    used.push(i as usize);
                }
                indices.push(*new);
            }
        }
        if indices.is_empty() {
            return None;
        }
        fn pick<T: Copy>(values: &[T], used: &[usize]) -> Vec<T> {
            used.iter().map(|&i| values[i]).collect()
        }
        let positions = pick(&self.positions, &used);
        let (min, max) = positions
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(min, max), &p| {
                (min.min(p.into()), max.max(p.into()))
            });
        let primitive = Primitive {
            id: Id::new(),
            positions,
            normals: pick(&self.normals, &used),
            uvs: self
                .uvs
                .each_ref()
                .map(|uv| uv.as_ref().map(|uv| pick(uv, &used))),
            colors: self.colors.as_ref().map(|c| pick(c, &used)),
            tangents: self.tangents.as_ref().map(|t| pick(t, &used)),
            indices,
            material: self.material.clone(),
            min,
            max,
        };
        Some((primitive, used))
    }
}

impl std::fmt::Debug for Primitive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Primitive({} vertices, {} triangles)",
            self.positions.len(),
            self.triangle_count()
        )
    }
}

/// Area-weighted vertex normals of an indexed triangle list.
pub fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut sums = vec![Vec3::ZERO; positions.len()];
    for t in indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| Vec3::from(positions[i as usize]));
        // The cross product's length is twice the area: bigger faces count more.
        let n = (b - a).cross(c - a);
        for &i in t {
            sums[i as usize] += n;
        }
    }
    sums.into_iter()
        .map(|n| n.try_normalize().unwrap_or(Vec3::Y).into())
        .collect()
}

/// A mesh: primitives drawn together, each with its own material.
#[derive(Debug)]
pub struct Mesh {
    pub id: Id,
    pub name: String,
    pub primitives: Vec<Primitive>,
}

impl Mesh {
    pub fn new(name: impl Into<String>, primitives: Vec<Primitive>) -> Self {
        Self {
            id: Id::new(),
            name: name.into(),
            primitives,
        }
    }

    /// Bounding box of all primitives, `None` if there are none.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        self.primitives
            .iter()
            .filter(|p| !p.positions.is_empty())
            .map(|p| (p.min, p.max))
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
    }
}

/// A node of a [`MeshScene`]: a transform, maybe a mesh, and children.
#[derive(Clone, Debug)]
pub struct MeshNode {
    pub name: String,
    /// Index of the parent node, which always comes earlier in the list.
    pub parent: Option<usize>,
    /// Transform relative to the parent (or the layer, for root nodes).
    pub local: Mat4,
    pub mesh: Option<Arc<Mesh>>,
    /// Hidden nodes hide their children too.
    pub visible: bool,
    /// Color matrix applied to this node and its children (linear RGB), and
    /// an opacity factor. Merging layers puts the difference between their
    /// color adjustments here.
    pub tint: Mat3,
    pub opacity: f32,
}

impl MeshNode {
    pub fn new(name: impl Into<String>, parent: Option<usize>, local: Mat4) -> Self {
        Self {
            name: name.into(),
            parent,
            local,
            mesh: None,
            visible: true,
            tint: Mat3::IDENTITY,
            opacity: 1.0,
        }
    }
}

impl PartialEq for MeshNode {
    fn eq(&self, other: &Self) -> bool {
        // Meshes compare by identity: comparing vertex data would be slow,
        // and two loads of the same file are different meshes anyway.
        let same_mesh = match (&self.mesh, &other.mesh) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same_mesh
            && self.name == other.name
            && self.parent == other.parent
            && self.local == other.local
            && self.visible == other.visible
            && self.tint == other.tint
            && self.opacity == other.opacity
    }
}

/// A node as drawn: its world transform, color and visibility with those
/// of its ancestors applied.
#[derive(Clone, Copy, Debug)]
pub struct ResolvedNode {
    /// Relative to the layer.
    pub matrix: Mat4,
    pub tint: Mat3,
    pub opacity: f32,
    pub visible: bool,
}

/// A hierarchy of mesh nodes, as in a glTF scene.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshScene {
    /// Parents come before their children.
    pub nodes: Vec<MeshNode>,
}

/// What a mesh file holds: its meshes, and any splats placed among them
/// (as a glTF's `KHR_gaussian_splatting` primitives are). Build it with
/// [`MeshFile::new`], adding the splats with the struct update syntax,
/// `MeshFile { splats, ..MeshFile::new(scene) }`, so that fields added
/// later get their defaults.
#[derive(Clone, Debug, Default)]
pub struct MeshFile {
    /// Has no meshes when the file holds only splats.
    pub scene: MeshScene,
    pub splats: Vec<PlacedSplats>,
}

impl MeshFile {
    /// Just the meshes.
    pub fn new(scene: MeshScene) -> Self {
        Self {
            scene,
            splats: Vec::new(),
        }
    }
}

/// Splats in a mesh file, where the file puts them.
#[derive(Clone, Debug)]
pub struct PlacedSplats {
    /// What the file calls them (their node or mesh); empty if nothing.
    pub name: String,
    /// From the splats' own space to the file's, which is its meshes'
    /// (a root node's space).
    pub transform: Mat4,
    pub cloud: crate::SplatCloud,
}

/// Triangle and vertex counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshStats {
    pub meshes: usize,
    pub triangles: usize,
    pub vertices: usize,
}

impl MeshScene {
    /// A scene of one node holding `mesh`.
    pub fn single(mesh: Mesh) -> Self {
        let mut node = MeshNode::new(mesh.name.clone(), None, Mat4::IDENTITY);
        node.mesh = Some(Arc::new(mesh));
        Self { nodes: vec![node] }
    }

    /// Every node with its ancestors' transforms, colors and visibility applied.
    pub fn resolve(&self) -> Vec<ResolvedNode> {
        let mut out: Vec<ResolvedNode> = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            let own = ResolvedNode {
                matrix: node.local,
                tint: node.tint,
                opacity: node.opacity,
                visible: node.visible,
            };
            let resolved = match node.parent.and_then(|p| out.get(p)) {
                Some(parent) => ResolvedNode {
                    matrix: parent.matrix * own.matrix,
                    tint: parent.tint * own.tint,
                    opacity: parent.opacity * own.opacity,
                    visible: parent.visible && own.visible,
                },
                None => own,
            };
            out.push(resolved);
        }
        out
    }

    /// Bounding box of the visible meshes after `model` (the layer's
    /// transform), `None` if nothing is visible.
    pub fn bounds(&self, model: Mat4) -> Option<(Vec3, Vec3)> {
        let resolved = self.resolve();
        let mut bounds: Option<(Vec3, Vec3)> = None;
        for (node, r) in self.nodes.iter().zip(&resolved) {
            let (Some(mesh), true) = (&node.mesh, r.visible) else {
                continue;
            };
            let Some((min, max)) = mesh.bounds() else {
                continue;
            };
            let m = model * r.matrix;
            for corner in 0..8 {
                let pick = |bit: usize, lo: f32, hi: f32| if corner & bit == 0 { lo } else { hi };
                let p = Vec3::new(
                    pick(1, min.x, max.x),
                    pick(2, min.y, max.y),
                    pick(4, min.z, max.z),
                );
                let p = m.transform_point3(p);
                bounds = Some(match bounds {
                    Some((lo, hi)) => (lo.min(p), hi.max(p)),
                    None => (p, p),
                });
            }
        }
        bounds
    }

    /// Counts over all nodes (a mesh used by two nodes counts twice).
    pub fn stats(&self) -> MeshStats {
        let mut stats = MeshStats::default();
        for mesh in self.nodes.iter().filter_map(|n| n.mesh.as_ref()) {
            stats.meshes += 1;
            for p in &mesh.primitives {
                stats.triangles += p.triangle_count();
                stats.vertices += p.positions.len();
            }
        }
        stats
    }

    /// Appends `other`'s nodes. Its root nodes get `relative` applied to
    /// their transforms and `tint`/`opacity` to their colors, so they look
    /// the same in this scene's layer as they did in theirs.
    pub fn append(&mut self, other: &MeshScene, relative: Mat4, tint: Mat3, opacity: f32) {
        let offset = self.nodes.len();
        for node in &other.nodes {
            let mut node = node.clone();
            match &mut node.parent {
                Some(parent) => *parent += offset,
                None => {
                    node.local = relative * node.local;
                    node.tint = tint * node.tint;
                    node.opacity *= opacity;
                }
            }
            self.nodes.push(node);
        }
    }

    /// The nodes whose parent is `parent` (`None` = root nodes).
    pub fn children(&self, parent: Option<usize>) -> impl Iterator<Item = usize> + '_ {
        (0..self.nodes.len()).filter(move |&i| self.nodes[i].parent == parent)
    }

    /// Appends the visible meshes to `out` with `model` (the layer's
    /// transform) and the nodes' transforms applied, and colors multiplied
    /// by `tint`/`opacity`, the nodes' and the materials' base colors.
    /// Textures are left out.
    pub fn flatten_into(&self, model: Mat4, tint: Mat3, opacity: f32, out: &mut FlatMesh) {
        for (node, resolved) in self.nodes.iter().zip(self.resolve()) {
            let (Some(mesh), true) = (&node.mesh, resolved.visible) else {
                continue;
            };
            let m = model * resolved.matrix;
            // Normals transform with the inverse transpose, which keeps them
            // square to the surface under non-uniform scaling.
            let normal_matrix = Mat3::from_mat4(m).inverse().transpose();
            // A mirroring transform turns faces inside out: swap the winding back.
            let mirrored = Mat3::from_mat4(m).determinant() < 0.0;
            let color = tint * resolved.tint;
            for p in &mesh.primitives {
                let base = out.positions.len() as u32;
                out.positions.extend(
                    p.positions
                        .iter()
                        .map(|&v| m.transform_point3(Vec3::from(v)).to_array()),
                );
                out.normals.extend(p.normals.iter().map(|&n| {
                    (normal_matrix * Vec3::from(n))
                        .try_normalize()
                        .unwrap_or(Vec3::Y)
                        .to_array()
                }));
                let [r0, g0, b0, a0] = p.material.base_color;
                let vertex_color = |i: usize| p.colors.as_ref().map_or([1.0; 4], |c| c[i]);
                out.colors.extend((0..p.positions.len()).map(|i| {
                    let [r, g, b, a] = vertex_color(i);
                    let c = color * Vec3::new(r * r0, g * g0, b * b0);
                    [c.x, c.y, c.z, a * a0 * opacity * resolved.opacity]
                }));
                for t in p.indices.as_chunks::<3>().0 {
                    let [a, b, c] = t.map(|i| i + base);
                    out.indices
                        .extend(if mirrored { [a, c, b] } else { [a, b, c] });
                }
            }
        }
    }
}

/// Triangles with all transforms and colors applied, one list for a whole
/// document: what mesh exporters write.
#[derive(Clone, Debug, Default)]
pub struct FlatMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Linear RGBA.
    pub colors: Vec<[f32; 4]>,
    /// Three per triangle, counter-clockwise seen from the front.
    pub indices: Vec<u32>,
}

impl FlatMesh {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Applies `m` to positions and normals (e.g. turning the scene's up to +Y).
    pub fn transform(&mut self, m: Mat4) {
        let normal_matrix = Mat3::from_mat4(m).inverse().transpose();
        for p in &mut self.positions {
            *p = m.transform_point3((*p).into()).into();
        }
        for n in &mut self.normals {
            *n = (normal_matrix * Vec3::from(*n))
                .try_normalize()
                .unwrap_or(Vec3::Y)
                .into();
        }
        if Mat3::from_mat4(m).determinant() < 0.0 {
            for t in self.indices.as_chunks_mut::<3>().0 {
                t.swap(1, 2);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle() -> Mesh {
        let p = Primitive::new(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            None,
            vec![0, 1, 2],
            Arc::new(Material::default()),
        );
        Mesh::new("tri", vec![p])
    }

    #[test]
    fn normals_are_computed_from_faces() {
        let mesh = triangle();
        assert_eq!(mesh.primitives[0].normals, vec![[0.0, 0.0, 1.0]; 3]);
        assert_eq!(mesh.bounds(), Some((Vec3::ZERO, Vec3::new(1.0, 1.0, 0.0))));
    }

    #[test]
    fn subset_keeps_only_the_vertices_it_uses() {
        let mut p = Primitive::new(
            vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [5.0, 5.0, 5.0]],
            None,
            vec![0, 1, 2, 3, 1, 2],
            Arc::new(Material::default()),
        );
        p.colors = Some(vec![[0.0; 4], [1.0; 4], [2.0; 4], [3.0; 4]]);
        let second = p.subset(&[false, true]).unwrap();
        assert_eq!(
            second.positions,
            [[5.0, 5.0, 5.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
        );
        assert_eq!(second.indices, [0, 1, 2]);
        assert_eq!(second.colors.unwrap(), [[3.0; 4], [1.0; 4], [2.0; 4]]);
        assert_eq!(second.min, Vec3::ZERO);
        assert_ne!(second.id, p.id);
        assert!(p.subset(&[false, false]).is_none());
    }

    #[test]
    fn bad_indices_are_dropped() {
        let p = Primitive::new(
            vec![[0.0; 3]; 3],
            None,
            vec![0, 1, 2, 0, 1, 7, 2],
            Arc::new(Material::default()),
        );
        assert_eq!(p.indices, [0, 1, 2]);
    }

    #[test]
    fn hierarchy_resolves_transforms_and_visibility() {
        let mut scene = MeshScene::single(triangle());
        scene.nodes[0].local = Mat4::from_translation(Vec3::X);
        let mut child = MeshNode::new("child", Some(0), Mat4::from_translation(Vec3::Y));
        child.mesh = scene.nodes[0].mesh.clone();
        scene.nodes.push(child);
        let r = scene.resolve();
        assert_eq!(r[1].matrix.w_axis.truncate(), Vec3::new(1.0, 1.0, 0.0));
        let (_, max) = scene.bounds(Mat4::IDENTITY).unwrap();
        assert_eq!(max, Vec3::new(2.0, 2.0, 0.0));

        scene.nodes[0].visible = false;
        assert!(!scene.resolve()[1].visible);
        assert_eq!(scene.bounds(Mat4::IDENTITY), None);
        assert_eq!(scene.stats().triangles, 2);
    }

    #[test]
    fn append_keeps_world_placement() {
        let mut a = MeshScene::single(triangle());
        let b = MeshScene::single(triangle());
        let relative = Mat4::from_translation(Vec3::Z * 3.0);
        a.append(&b, relative, Mat3::from_diagonal(Vec3::splat(0.5)), 0.5);
        assert_eq!(a.nodes.len(), 2);
        assert_eq!(a.nodes[1].local, relative);
        assert_eq!(a.nodes[1].opacity, 0.5);
        assert_eq!(a.children(None).count(), 2);
    }
}
