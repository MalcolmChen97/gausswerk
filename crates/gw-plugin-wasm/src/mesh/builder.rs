//! A scene of meshes a plugin builds (`mesh-builder`): a mesh format's for the
//! file it reads, or the plugin's own for a new layer. Checked a piece at a
//! time, then made into the app's [`MeshScene`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::mesh::{
    AlphaMode, Filter, Id, Material, Mesh, MeshFile, MeshNode, MeshScene, Primitive, Sampler,
    Texture, TextureRef, Wrap,
};

use crate::app_control::MAX_NOTICE;
use crate::bindings::gausswerk::plugin::mesh_io::{self as wit, HostMeshBuilder};
use crate::engine::{self, HostResult, Resource};
use crate::format::too_large;
use crate::host::State;

/// The largest texture side taken: what the app keeps of its own files'
/// textures (WebGPU guarantees 8192).
pub(crate) const MAX_TEXTURE_SIDE: u32 = 8192;

/// What each texture, material, mesh, primitive and node counts against the
/// bytes the host holds for a plugin, besides its data: so that a plugin
/// can't add millions of empty ones either.
const ITEM: usize = 256;

/// A primitive being read.
#[derive(Default)]
struct Part {
    material: Option<usize>,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: [Vec<[f32; 2]>; 2],
    colors: Vec<[f32; 4]>,
    /// Which optional lists its vertices have (normals, uvs, uvs2,
    /// colors): its first chunk's, which the others must match.
    lists: Option<[bool; 4]>,
    indices: Vec<u32>,
}

struct PartMesh {
    name: String,
    parts: Vec<Part>,
}

/// The host's side of a `mesh-builder` handle: the scene built so far.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Builder {
    textures: Vec<Arc<Texture>>,
    materials: Vec<Arc<Material>>,
    meshes: Vec<PartMesh>,
    nodes: Vec<MeshNode>,
    /// Each node's mesh, by number (made `Arc`s once built).
    node_meshes: Vec<Option<usize>>,
    /// [`MeshFile::left_out`]; `None` for a scene that's no file's.
    left_out: Option<Vec<String>>,
    /// What the host holds for the plugin: the store's memory limit only
    /// covers the plugin's own memory.
    held: Share,
}

/// The bytes the host holds in all of a plugin's builders together, up to a
/// limit.
pub(crate) struct Room {
    /// Shared with the builders, each of which gives its bytes back when it's
    /// dropped, wherever that is.
    used: Arc<AtomicUsize>,
    limit: usize,
}

impl Room {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            used: Arc::default(),
            limit,
        }
    }
}

/// A builder's bytes of its plugin's [`Room`].
struct Share {
    mine: usize,
    used: Arc<AtomicUsize>,
    limit: usize,
}

impl Share {
    /// Counts `bytes` more, or says they'd be too many.
    fn take(&mut self, bytes: usize) -> Result<(), String> {
        let used = self.used.load(Ordering::Relaxed).saturating_add(bytes);
        if used > self.limit {
            return Err(too_large(self.limit));
        }
        self.used.store(used, Ordering::Relaxed);
        self.mine += bytes;
        Ok(())
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.used.fetch_sub(self.mine, Ordering::Relaxed);
    }
}

/// Primitive `part` of mesh `mesh`. A function of the meshes rather than a
/// method of the state, so the state's other fields (its budget) can be
/// changed while the primitive is borrowed.
fn find_part(meshes: &mut [PartMesh], mesh: u32, part: u32) -> Result<&mut Part, String> {
    let mesh = meshes
        .get_mut(mesh as usize)
        .ok_or_else(|| format!("no mesh {mesh}"))?;
    let name = &mesh.name;
    let n = mesh.parts.len();
    mesh.parts
        .get_mut(part as usize)
        .ok_or_else(|| format!("{name} has {n} primitives, not {}", part + 1))
}

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

impl Builder {
    /// An empty scene of the plugin's own, which takes its bytes from
    /// `room`.
    fn new(room: &Room) -> Self {
        Self {
            textures: Vec::new(),
            materials: Vec::new(),
            meshes: Vec::new(),
            nodes: Vec::new(),
            node_meshes: Vec::new(),
            left_out: None,
            held: Share {
                mine: 0,
                used: Arc::clone(&room.used),
                limit: room.limit,
            },
        }
    }

    /// One for a file being read, which can leave things out.
    pub(super) fn reading(room: &Room) -> Self {
        Self {
            left_out: Some(Vec::new()),
            ..Self::new(room)
        }
    }

    fn add_texture(&mut self, texture: wit::Texture) -> Result<u32, String> {
        let wit::Texture {
            name,
            width,
            height,
            pixels,
        } = texture;
        if !(1..=MAX_TEXTURE_SIDE).contains(&width) || !(1..=MAX_TEXTURE_SIDE).contains(&height) {
            return Err(format!(
                "texture {name}: {width}×{height} pixels (1 to {MAX_TEXTURE_SIDE} a side)"
            ));
        }
        let expected = width as usize * height as usize * 4;
        if pixels.len() != expected {
            return Err(format!(
                "texture {name}: {} bytes for {width}×{height} pixels ({expected} expected)",
                pixels.len()
            ));
        }
        self.held.take(ITEM + pixels.len())?;
        self.textures
            .push(Arc::new(Texture::new(name, width, height, pixels)));
        Ok(self.textures.len() as u32 - 1)
    }

    /// The texture a material uses, checked.
    fn texture_ref(&self, used: Option<wit::TextureRef>) -> Result<Option<TextureRef>, String> {
        let Some(used) = used else {
            return Ok(None);
        };
        let texture = self
            .textures
            .get(used.texture as usize)
            .ok_or_else(|| format!("no texture {}", used.texture))?;
        if used.uv_set > 1 {
            return Err(format!(
                "texture coordinates {} (0 or 1 expected)",
                used.uv_set
            ));
        }
        let filter = if used.nearest {
            Filter::Nearest
        } else {
            Filter::Linear
        };
        Ok(Some(TextureRef {
            sampler: Sampler {
                wrap_u: used.wrap_u.into(),
                wrap_v: used.wrap_v.into(),
                mag: filter,
                min: filter,
                mip: Filter::Linear,
            },
            uv_set: used.uv_set,
            ..TextureRef::new(Arc::clone(texture))
        }))
    }

    fn add_material(&mut self, m: wit::Material) -> Result<u32, String> {
        let (r, g, b, a) = m.base_color;
        let (er, eg, eb) = m.emissive;
        let cutoff = match m.alpha_mode {
            wit::AlphaMode::Mask(cutoff) => cutoff,
            _ => 0.0,
        };
        let numbers = [
            r,
            g,
            b,
            a,
            m.metallic,
            m.roughness,
            m.normal_scale,
            m.occlusion_strength,
            er,
            eg,
            eb,
            cutoff,
        ];
        if !finite(&numbers) {
            return Err(format!("material {}: a number that isn't one", m.name));
        }
        let unit = |v: f32| v.clamp(0.0, 1.0);
        // A closure can't use `?` for the function around it, so each
        // texture is checked here, its error naming the material.
        let texture = |used| {
            self.texture_ref(used)
                .map_err(|e| format!("material {}: {e}", m.name))
        };
        let material = Material {
            id: Id::new(),
            name: m.name.clone(),
            base_color: [r, g, b, a].map(unit),
            base_color_texture: texture(m.base_color_texture)?,
            metallic: unit(m.metallic),
            roughness: unit(m.roughness),
            metallic_roughness_texture: texture(m.metallic_roughness_texture)?,
            normal_texture: texture(m.normal_texture)?,
            normal_scale: m.normal_scale,
            occlusion_texture: texture(m.occlusion_texture)?,
            occlusion_strength: unit(m.occlusion_strength),
            emissive: [er, eg, eb].map(|v| v.max(0.0)),
            emissive_texture: texture(m.emissive_texture)?,
            alpha_mode: match m.alpha_mode {
                wit::AlphaMode::Opaque => AlphaMode::Opaque,
                wit::AlphaMode::Mask(cutoff) => AlphaMode::Mask(unit(cutoff)),
                wit::AlphaMode::Blend => AlphaMode::Blend,
            },
            double_sided: m.double_sided,
            unlit: m.unlit,
        };
        self.held.take(ITEM + material.name.len())?;
        self.materials.push(Arc::new(material));
        Ok(self.materials.len() as u32 - 1)
    }

    fn add_mesh(&mut self, name: String) -> Result<u32, String> {
        self.held.take(ITEM + name.len())?;
        self.meshes.push(PartMesh {
            name,
            parts: Vec::new(),
        });
        Ok(self.meshes.len() as u32 - 1)
    }

    fn add_primitive(&mut self, mesh: u32, material: Option<u32>) -> Result<u32, String> {
        if let Some(material) = material.filter(|&m| m as usize >= self.materials.len()) {
            return Err(format!("no material {material}"));
        }
        self.held.take(ITEM)?;
        let parts = &mut self
            .meshes
            .get_mut(mesh as usize)
            .ok_or_else(|| format!("no mesh {mesh}"))?
            .parts;
        parts.push(Part {
            material: material.map(|m| m as usize),
            ..Part::default()
        });
        Ok(parts.len() as u32 - 1)
    }

    fn add_vertices(&mut self, mesh: u32, part: u32, v: wit::Vertices) -> Result<(), String> {
        let n = v.positions.len() / 3;
        let lists = [&v.normals, &v.uvs, &v.uvs2, &v.colors].map(|l| !l.is_empty());
        let size = |list: &Vec<f32>, per: usize| list.is_empty() || list.len() == per * n;
        let agree = v.positions.len() == 3 * n
            && size(&v.normals, 3)
            && size(&v.uvs, 2)
            && size(&v.uvs2, 2)
            && size(&v.colors, 4);
        if !agree {
            return Err("the vertices' lists don't agree on how many there are".into());
        }
        if n == 0 {
            return Ok(());
        }
        let all = [&v.positions, &v.normals, &v.uvs, &v.uvs2, &v.colors];
        if !all.iter().all(|list| finite(list)) {
            return Err("a vertex value that isn't a number".into());
        }
        let bytes = all.iter().map(|list| list.len() * 4).sum();
        let p = find_part(&mut self.meshes, mesh, part)?;
        if p.lists.is_some_and(|had| had != lists) {
            return Err("vertices with other lists than the primitive's first".into());
        }
        self.held.take(bytes)?;
        p.lists = Some(lists);
        p.positions.extend_from_slice(v.positions.as_chunks().0);
        p.normals.extend(
            v.normals
                .as_chunks::<3>()
                .0
                .iter()
                .map(|&n| Vec3::from(n).try_normalize().unwrap_or(Vec3::Y).to_array()),
        );
        p.uvs[0].extend_from_slice(v.uvs.as_chunks().0);
        p.uvs[1].extend_from_slice(v.uvs2.as_chunks().0);
        p.colors.extend(
            v.colors
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| c.map(|v| v.clamp(0.0, 1.0))),
        );
        Ok(())
    }

    fn add_triangles(&mut self, mesh: u32, part: u32, indices: Vec<u32>) -> Result<(), String> {
        if !indices.len().is_multiple_of(3) {
            return Err(format!(
                "{} vertex numbers: not three per triangle",
                indices.len()
            ));
        }
        let p = find_part(&mut self.meshes, mesh, part)?;
        let n = p.positions.len();
        if let Some(&i) = indices.iter().find(|&&i| i as usize >= n) {
            return Err(format!("vertex {i} of a primitive with {n}"));
        }
        self.held.take(indices.len() * 4)?;
        p.indices.extend_from_slice(&indices);
        Ok(())
    }

    fn add_node(&mut self, node: wit::Node) -> Result<u32, String> {
        let wit::Node {
            name,
            parent,
            transform,
            mesh,
        } = node;
        if let Some(parent) = parent.filter(|&p| p as usize >= self.nodes.len()) {
            return Err(format!("node {name}: no node {parent} before it"));
        }
        if let Some(mesh) = mesh.filter(|&m| m as usize >= self.meshes.len()) {
            return Err(format!("node {name}: no mesh {mesh}"));
        }
        if transform.len() != 16 || !finite(&transform) {
            return Err(format!(
                "node {name}: a transform of {} numbers (16 expected)",
                transform.len()
            ));
        }
        self.held.take(ITEM + name.len())?;
        let local = Mat4::from_cols_slice(&transform);
        self.nodes
            .push(MeshNode::new(name, parent.map(|p| p as usize), local));
        self.node_meshes.push(mesh.map(|m| m as usize));
        Ok(self.nodes.len() as u32 - 1)
    }

    fn leave_out(&mut self, what: String) -> Result<(), String> {
        if what.chars().count() > MAX_NOTICE {
            return Err(format!("what's left out in over {MAX_NOTICE} characters"));
        }
        let Some(left_out) = &mut self.left_out else {
            return Err("only a file's scene leaves things out: say it with `notify`".into());
        };
        self.held.take(ITEM + what.len())?;
        left_out.push(what);
        Ok(())
    }

    /// What was built, in the app's types. Every number in it was checked
    /// when added.
    pub(crate) fn finish(self) -> MeshFile {
        let plain = Arc::new(Material::default());
        let meshes: Vec<Arc<Mesh>> = self
            .meshes
            .into_iter()
            .map(|mesh| {
                let primitives = mesh.parts.into_iter().map(|p| {
                    let [has_normals, ..] = p.lists.unwrap_or_default();
                    let material = p.material.map_or(&plain, |m| &self.materials[m]);
                    let normals = has_normals.then_some(p.normals);
                    let mut primitive =
                        Primitive::new(p.positions, normals, p.indices, Arc::clone(material));
                    let [uvs, uvs2] = p.uvs;
                    primitive.uvs = [uvs, uvs2].map(|uv| Some(uv).filter(|uv| !uv.is_empty()));
                    primitive.colors = Some(p.colors).filter(|c| !c.is_empty());
                    primitive
                });
                Arc::new(Mesh::new(mesh.name, primitives.collect()))
            })
            .collect();
        let mut nodes = self.nodes;
        if nodes.is_empty() {
            // A node at the top for each mesh.
            nodes = meshes
                .iter()
                .map(|mesh| MeshNode::new(mesh.name.clone(), None, Mat4::IDENTITY))
                .collect();
            for (node, mesh) in nodes.iter_mut().zip(&meshes) {
                node.mesh = Some(Arc::clone(mesh));
            }
        } else {
            for (node, mesh) in nodes.iter_mut().zip(self.node_meshes) {
                node.mesh = mesh.map(|m| Arc::clone(&meshes[m]));
            }
        }
        MeshFile {
            left_out: self.left_out.unwrap_or_default(),
            ..MeshFile::new(MeshScene { nodes })
        }
    }
}

impl From<wit::Wrap> for Wrap {
    fn from(wrap: wit::Wrap) -> Self {
        match wrap {
            wit::Wrap::Repeat => Self::Repeat,
            wit::Wrap::MirroredRepeat => Self::MirroredRepeat,
            wit::Wrap::ClampToEdge => Self::ClampToEdge,
        }
    }
}

impl State {
    fn builder(&mut self, builder: &Resource<Builder>) -> engine::Result<&mut Builder> {
        Ok(self.table.get_mut(builder)?)
    }
}

impl HostMeshBuilder for State {
    fn new(&mut self) -> engine::Result<Resource<Builder>> {
        let builder = Builder::new(&self.builders);
        Ok(self.table.push(builder)?)
    }

    fn add_texture(
        &mut self,
        builder: Resource<Builder>,
        texture: wit::Texture,
    ) -> HostResult<u32> {
        Ok(self.builder(&builder)?.add_texture(texture))
    }

    fn add_material(
        &mut self,
        builder: Resource<Builder>,
        material: wit::Material,
    ) -> HostResult<u32> {
        Ok(self.builder(&builder)?.add_material(material))
    }

    fn add_mesh(&mut self, builder: Resource<Builder>, name: String) -> HostResult<u32> {
        Ok(self.builder(&builder)?.add_mesh(name))
    }

    fn add_primitive(
        &mut self,
        builder: Resource<Builder>,
        mesh: u32,
        material: Option<u32>,
    ) -> HostResult<u32> {
        Ok(self.builder(&builder)?.add_primitive(mesh, material))
    }

    fn add_vertices(
        &mut self,
        builder: Resource<Builder>,
        mesh: u32,
        primitive: u32,
        vertices: wit::Vertices,
    ) -> HostResult {
        Ok(self
            .builder(&builder)?
            .add_vertices(mesh, primitive, vertices))
    }

    fn add_triangles(
        &mut self,
        builder: Resource<Builder>,
        mesh: u32,
        primitive: u32,
        indices: Vec<u32>,
    ) -> HostResult {
        Ok(self
            .builder(&builder)?
            .add_triangles(mesh, primitive, indices))
    }

    fn add_node(&mut self, builder: Resource<Builder>, node: wit::Node) -> HostResult<u32> {
        Ok(self.builder(&builder)?.add_node(node))
    }

    fn leave_out(&mut self, builder: Resource<Builder>, what: String) -> HostResult {
        Ok(self.builder(&builder)?.leave_out(what))
    }

    fn drop(&mut self, builder: Resource<Builder>) -> engine::Result<()> {
        self.table.delete(builder)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builders_share_a_room_and_give_their_bytes_back() {
        let room = Room::new(2 * ITEM);
        let mut one = Builder::new(&room);
        let mut two = Builder::new(&room);
        assert_eq!(one.add_mesh(String::new()), Ok(0));
        assert_eq!(two.add_mesh(String::new()), Ok(0));
        assert!(one.add_mesh(String::new()).is_err());
        drop(two);
        assert_eq!(one.add_mesh(String::new()), Ok(1));
        one.finish();
        assert_eq!(room.used.load(Ordering::Relaxed), 0);
    }
}
