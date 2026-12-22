//! Mesh file formats from plugins, as `format.rs` has splat formats: a
//! [`WasmMeshFormat`] reads and writes files on whichever thread asks, each
//! time in a fresh instance of its plugin (on the web, in its side
//! instance). The `mesh-io` interface is what
//! those calls are lent: the scene being built (checked a piece at a time,
//! then made into the app's [`MeshScene`] once the call returns), or the
//! scene being written, numbered as the plugin would have built it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::mesh::{
    AlphaMode, Filter, Id, Material, Mesh, MeshFile, MeshNode, MeshScene, Primitive, Sampler,
    Texture, TextureRef, Wrap,
};
use gw_plugin_api::{MeshFormat, Resolver};

use crate::app_control::MAX_NOTICE;
use crate::bindings::gausswerk::plugin::mesh_io::{
    self as wit, Host, HostMeshBuilder, HostMeshScene,
};
use crate::engine::{Resource, format_err};
use crate::files::Files;
use crate::format::{FileState, too_large};
use crate::host::{State, span};
use crate::{Template, engine};

/// The host's side of the `mesh-io` handles. Plugins only get borrowed
/// ones, which name whatever the call is reading into or writing.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Building;
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Writing;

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

/// What a mesh format's call reads into or writes, in its store.
#[derive(Default)]
pub(crate) struct MeshState {
    textures: Vec<Arc<Texture>>,
    materials: Vec<Arc<Material>>,
    meshes: Vec<PartMesh>,
    nodes: Vec<MeshNode>,
    /// Each node's mesh, by number (made `Arc`s once read).
    node_meshes: Vec<Option<usize>>,
    /// [`MeshFile::left_out`]
    left_out: Vec<String>,
    /// What the host holds for the plugin: the store's memory limit only
    /// covers the plugin's own memory.
    held: Budget,
    /// The scene being written.
    writing: Option<Catalog>,
}

/// Bytes the host holds (or reads) for a plugin's call, up to a limit.
#[derive(Default)]
pub(crate) struct Budget {
    used: usize,
    limit: usize,
}

impl Budget {
    pub(crate) fn new(limit: usize) -> Self {
        Self { used: 0, limit }
    }

    /// Counts `bytes` more, or says they'd be too many.
    pub(crate) fn take(&mut self, bytes: usize) -> Result<(), String> {
        let used = self.used.saturating_add(bytes);
        if used > self.limit {
            return Err(too_large(self.limit));
        }
        self.used = used;
        Ok(())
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

impl MeshState {
    fn building(room: usize) -> Self {
        Self {
            held: Budget::new(room),
            ..Self::default()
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
        self.held.take(ITEM + what.len())?;
        self.left_out.push(what);
        Ok(())
    }

    /// The file read, in the app's types. Every number in it was checked
    /// when added.
    fn finish(self) -> MeshFile {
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
            left_out: self.left_out,
            ..MeshFile::new(MeshScene { nodes })
        }
    }
}

/// The scene being written, numbered as a plugin reads it: its meshes,
/// materials and textures each once, however many nodes or materials use
/// them.
pub(crate) struct Catalog {
    nodes: Vec<wit::Node>,
    world: Vec<f32>,
    meshes: Vec<Arc<Mesh>>,
    /// Each mesh's primitives' material numbers.
    materials_of: Vec<Vec<u32>>,
    materials: Vec<wit::Material>,
    textures: Vec<Arc<Texture>>,
}

impl Catalog {
    fn new(scene: &MeshScene) -> Self {
        let mut catalog = Self {
            nodes: Vec::with_capacity(scene.nodes.len()),
            world: scene
                .resolve()
                .iter()
                .flat_map(|r| r.matrix.to_cols_array())
                .collect(),
            meshes: Vec::new(),
            materials_of: Vec::new(),
            materials: Vec::new(),
            textures: Vec::new(),
        };
        // Numbers by id: each is numbered when first met.
        let mut mesh_numbers = HashMap::new();
        let mut material_numbers = HashMap::new();
        let mut texture_numbers = HashMap::new();
        for node in &scene.nodes {
            let mesh = node.mesh.as_ref().map(|mesh| {
                *mesh_numbers.entry(mesh.id).or_insert_with(|| {
                    let materials = mesh
                        .primitives
                        .iter()
                        .map(|p| {
                            let m = &p.material;
                            *material_numbers.entry(m.id).or_insert_with(|| {
                                let wit = catalog.material(m, &mut texture_numbers);
                                catalog.materials.push(wit);
                                catalog.materials.len() as u32 - 1
                            })
                        })
                        .collect();
                    catalog.meshes.push(Arc::clone(mesh));
                    catalog.materials_of.push(materials);
                    catalog.meshes.len() as u32 - 1
                })
            });
            catalog.nodes.push(wit::Node {
                name: node.name.clone(),
                parent: node.parent.map(|p| p as u32),
                transform: node.local.to_cols_array().to_vec(),
                mesh,
            });
        }
        catalog
    }

    /// `m` as a plugin reads it, its textures numbered.
    fn material(&mut self, m: &Material, numbers: &mut HashMap<Id, u32>) -> wit::Material {
        let mut texture = |used: &Option<TextureRef>| {
            let used = used.as_ref()?;
            let texture = *numbers.entry(used.texture.id).or_insert_with(|| {
                self.textures.push(Arc::clone(&used.texture));
                self.textures.len() as u32 - 1
            });
            Some(wit::TextureRef {
                texture,
                uv_set: used.uv_set,
                wrap_u: used.sampler.wrap_u.into(),
                wrap_v: used.sampler.wrap_v.into(),
                nearest: used.sampler.mag == Filter::Nearest,
            })
        };
        let [r, g, b, a] = m.base_color;
        let [er, eg, eb] = m.emissive;
        wit::Material {
            name: m.name.clone(),
            base_color: (r, g, b, a),
            base_color_texture: texture(&m.base_color_texture),
            metallic: m.metallic,
            roughness: m.roughness,
            metallic_roughness_texture: texture(&m.metallic_roughness_texture),
            normal_texture: texture(&m.normal_texture),
            normal_scale: m.normal_scale,
            occlusion_texture: texture(&m.occlusion_texture),
            occlusion_strength: m.occlusion_strength,
            emissive: (er, eg, eb),
            emissive_texture: texture(&m.emissive_texture),
            alpha_mode: match m.alpha_mode {
                AlphaMode::Opaque => wit::AlphaMode::Opaque,
                AlphaMode::Mask(cutoff) => wit::AlphaMode::Mask(cutoff),
                AlphaMode::Blend => wit::AlphaMode::Blend,
            },
            double_sided: m.double_sided,
            unlit: m.unlit,
        }
    }

    fn primitive(&self, mesh: u32, primitive: u32) -> Option<&Primitive> {
        self.meshes
            .get(mesh as usize)?
            .primitives
            .get(primitive as usize)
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

impl From<Wrap> for wit::Wrap {
    fn from(wrap: Wrap) -> Self {
        match wrap {
            Wrap::Repeat => Self::Repeat,
            Wrap::MirroredRepeat => Self::MirroredRepeat,
            Wrap::ClampToEdge => Self::ClampToEdge,
        }
    }
}

fn no_vertices() -> wit::Vertices {
    wit::Vertices {
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        uvs2: Vec::new(),
        colors: Vec::new(),
    }
}

impl Host for State {}

impl HostMeshBuilder for State {
    fn add_texture(
        &mut self,
        _: Resource<Building>,
        texture: wit::Texture,
    ) -> engine::Result<Result<u32, String>> {
        Ok(self.mesh.add_texture(texture))
    }

    fn add_material(
        &mut self,
        _: Resource<Building>,
        material: wit::Material,
    ) -> engine::Result<Result<u32, String>> {
        Ok(self.mesh.add_material(material))
    }

    fn add_mesh(
        &mut self,
        _: Resource<Building>,
        name: String,
    ) -> engine::Result<Result<u32, String>> {
        Ok(self.mesh.add_mesh(name))
    }

    fn add_primitive(
        &mut self,
        _: Resource<Building>,
        mesh: u32,
        material: Option<u32>,
    ) -> engine::Result<Result<u32, String>> {
        Ok(self.mesh.add_primitive(mesh, material))
    }

    fn add_vertices(
        &mut self,
        _: Resource<Building>,
        mesh: u32,
        primitive: u32,
        vertices: wit::Vertices,
    ) -> engine::Result<Result<(), String>> {
        Ok(self.mesh.add_vertices(mesh, primitive, vertices))
    }

    fn add_triangles(
        &mut self,
        _: Resource<Building>,
        mesh: u32,
        primitive: u32,
        indices: Vec<u32>,
    ) -> engine::Result<Result<(), String>> {
        Ok(self.mesh.add_triangles(mesh, primitive, indices))
    }

    fn add_node(
        &mut self,
        _: Resource<Building>,
        node: wit::Node,
    ) -> engine::Result<Result<u32, String>> {
        Ok(self.mesh.add_node(node))
    }

    fn leave_out(
        &mut self,
        _: Resource<Building>,
        what: String,
    ) -> engine::Result<Result<(), String>> {
        Ok(self.mesh.leave_out(what))
    }

    // Only called for owned handles, which plugins never get.
    fn drop(&mut self, _: Resource<Building>) -> engine::Result<()> {
        Ok(())
    }
}

impl State {
    /// `f` with the scene being written, or a trap if there is none.
    fn with_scene<R>(&self, f: impl FnOnce(&Catalog) -> R) -> engine::Result<R> {
        match &self.mesh.writing {
            Some(catalog) => Ok(f(catalog)),
            None => Err(format_err!(
                "the scene is only lent during a call to `write-mesh`"
            )),
        }
    }
}

impl HostMeshScene for State {
    fn nodes(&mut self, _: Resource<Writing>) -> engine::Result<Vec<wit::Node>> {
        self.with_scene(|c| c.nodes.clone())
    }

    fn world_transforms(&mut self, _: Resource<Writing>) -> engine::Result<Vec<f32>> {
        self.with_scene(|c| c.world.clone())
    }

    fn meshes(&mut self, _: Resource<Writing>) -> engine::Result<Vec<wit::MeshInfo>> {
        self.with_scene(|c| {
            let info = |(mesh, materials): (&Arc<Mesh>, &Vec<u32>)| wit::MeshInfo {
                name: mesh.name.clone(),
                primitives: mesh
                    .primitives
                    .iter()
                    .zip(materials)
                    .map(|(p, &material)| wit::PrimitiveInfo {
                        material,
                        vertex_count: p.positions.len() as u32,
                        triangle_count: p.triangle_count() as u32,
                        has_uvs: p.uvs[0].is_some(),
                        has_uvs2: p.uvs[1].is_some(),
                        has_colors: p.colors.is_some(),
                    })
                    .collect(),
            };
            c.meshes.iter().zip(&c.materials_of).map(info).collect()
        })
    }

    fn materials(&mut self, _: Resource<Writing>) -> engine::Result<Vec<wit::Material>> {
        self.with_scene(|c| c.materials.clone())
    }

    fn texture_count(&mut self, _: Resource<Writing>) -> engine::Result<u32> {
        self.with_scene(|c| c.textures.len() as u32)
    }

    fn texture(
        &mut self,
        _: Resource<Writing>,
        index: u32,
    ) -> engine::Result<Option<wit::Texture>> {
        self.with_scene(|c| {
            let t = c.textures.get(index as usize)?;
            Some(wit::Texture {
                name: t.name.clone(),
                width: t.width,
                height: t.height,
                pixels: t.pixels.clone(),
            })
        })
    }

    fn vertices(
        &mut self,
        _: Resource<Writing>,
        mesh: u32,
        primitive: u32,
        start: u32,
        count: u32,
    ) -> engine::Result<wit::Vertices> {
        self.with_scene(|c| {
            let Some(p) = c.primitive(mesh, primitive) else {
                return no_vertices();
            };
            let span = span(start, count, p.positions.len());
            let flat3 = |list: &[[f32; 3]]| list[span.clone()].as_flattened().to_vec();
            let flat2 = |list: &Option<Vec<[f32; 2]>>| {
                list.as_ref()
                    .map_or(Vec::new(), |l| l[span.clone()].as_flattened().to_vec())
            };
            wit::Vertices {
                positions: flat3(&p.positions),
                normals: flat3(&p.normals),
                uvs: flat2(&p.uvs[0]),
                uvs2: flat2(&p.uvs[1]),
                colors: p
                    .colors
                    .as_ref()
                    .map_or(Vec::new(), |c| c[span.clone()].as_flattened().to_vec()),
            }
        })
    }

    fn triangles(
        &mut self,
        _: Resource<Writing>,
        mesh: u32,
        primitive: u32,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<u32>> {
        self.with_scene(|c| {
            let Some(p) = c.primitive(mesh, primitive) else {
                return Vec::new();
            };
            let span = span(start, count, p.triangle_count());
            p.indices[span.start * 3..span.end * 3].to_vec()
        })
    }

    fn drop(&mut self, _: Resource<Writing>) -> engine::Result<()> {
        Ok(())
    }
}

/// One of a plugin's mesh formats, registered like the app's own.
pub(crate) struct WasmMeshFormat {
    info: crate::registry::FormatSpec,
    /// `info.extensions`, as the trait hands them out (see `WasmFormat`).
    extensions: Vec<&'static str>,
    template: Arc<Template>,
}

impl WasmMeshFormat {
    /// `None` (and a log line) if the format can't be used: it reads and
    /// writes nothing, or has no extension to save with.
    pub(crate) fn new(info: crate::registry::FormatSpec, template: Arc<Template>) -> Option<Self> {
        let extensions = crate::format::extensions(&info.extensions);
        if extensions.is_empty() || !(info.reads || info.writes) {
            log::warn!(
                "{}: mesh format {} has no extension, or reads and writes nothing",
                template.name,
                info.name
            );
            return None;
        }
        Some(Self {
            info,
            extensions,
            template,
        })
    }
}

impl MeshFormat for WasmMeshFormat {
    fn name(&self) -> &str {
        &self.info.name
    }

    fn extensions(&self) -> &[&str] {
        &self.extensions
    }

    fn sniff(&self, data: &[u8]) -> bool {
        !self.info.magic.is_empty() && data.starts_with(&self.info.magic)
    }

    fn can_read(&self) -> bool {
        self.info.reads
    }

    fn can_write(&self) -> bool {
        self.info.writes
    }

    fn writes_y_up(&self) -> bool {
        self.info.y_up
    }

    /// Without the file's path, there are no files to fetch. Copies `data`:
    /// the app calls [`Self::read_from`].
    fn read(&self, data: &[u8], resolve: Resolver<'_>) -> Result<MeshFile, String> {
        self.read_from(None, Arc::new(data.to_vec()), resolve)
    }

    /// The app's `_resolve` isn't used: the plugin fetches files from
    /// `path`'s folder alone (see `files.rs`). The call owns the file, as
    /// `WasmFormat::read_shared`'s.
    #[cfg(wcmp)]
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        _resolve: Resolver<'_>,
    ) -> Result<MeshFile, String> {
        let call = crate::call::Call::ReadMesh {
            format: self.info.id.clone(),
            path: path.map(Path::to_path_buf),
            data,
        };
        self.template.call(call, None)?.into_mesh()
    }

    #[cfg(not(wcmp))]
    fn read_from(
        &self,
        path: Option<&Path>,
        data: Arc<Vec<u8>>,
        _resolve: Resolver<'_>,
    ) -> Result<MeshFile, String> {
        let room = self.template.limits.host_memory;
        let files = Files::new(path, room);
        let id = self.info.id.clone();
        let name = file_name(path);
        let state = self.template.mesh_call(
            move |state| {
                state.mesh = MeshState::building(room);
                state.files = files;
                state.source = Some(crate::format::Source { name, data });
            },
            move |guest, store| {
                let (source, out) = (Resource::new_borrow(0), Resource::new_borrow(0));
                let files = Resource::new_borrow(0);
                engine::now(guest.call_read_mesh(store, &id, source, out, files))
            },
            |state| std::mem::take(&mut state.mesh),
        )?;
        Ok(state.finish())
    }

    /// The call owns the scene (`Arc`s of its meshes, copying nothing).
    #[cfg(wcmp)]
    fn write(&self, scene: &MeshScene, out: &mut dyn std::io::Write) -> Result<(), String> {
        let call = crate::call::Call::WriteMesh {
            format: self.info.id.clone(),
            scene: scene.clone(),
        };
        let bytes = self.template.call(call, None)?.into_bytes()?;
        out.write_all(&bytes).map_err(|e| e.to_string())
    }

    #[cfg(not(wcmp))]
    fn write(&self, scene: &MeshScene, out: &mut dyn std::io::Write) -> Result<(), String> {
        // The catalog owns what it holds (`Arc`s of the meshes), as the
        // call must.
        let catalog = Catalog::new(scene);
        let file = FileState::new(self.template.limits.host_memory);
        let id = self.info.id.clone();
        let file = self.template.mesh_call(
            move |state| {
                state.mesh.writing = Some(catalog);
                state.file = file;
            },
            move |guest, store| {
                let (scene, output) = (Resource::new_borrow(0), Resource::new_borrow(0));
                engine::now(guest.call_write_mesh(store, &id, scene, output))
            },
            |state| std::mem::take(&mut state.file),
        )?;
        out.write_all(&file.output).map_err(|e| e.to_string())
    }
}

/// `path`'s file name, as `source.name` gives it; empty without one.
fn file_name(path: Option<&Path>) -> String {
    let name = path.and_then(Path::file_name);
    name.map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reads the mesh file `data` (at `path`, if known: the files it refers to
/// are fetched from its folder) with format `id` of `guest`, holding up to
/// `room` bytes of it in the host.
#[cfg(wcmp)]
pub(crate) fn read_mesh_with(
    guest: &crate::bindings::exports::gausswerk::plugin::formats::Guest,
    store: &mut engine::Store<State>,
    id: &str,
    path: Option<&Path>,
    data: &Arc<Vec<u8>>,
    room: usize,
) -> engine::Result<Result<MeshFile, String>> {
    let state = store.data_mut();
    state.mesh = MeshState::building(room);
    state.files = Files::new(path, room);
    state.source = Some(crate::format::Source {
        name: file_name(path),
        data: Arc::clone(data),
    });
    let (source, out) = (Resource::new_borrow(0), Resource::new_borrow(0));
    let files = Resource::new_borrow(0);
    let result = engine::now(guest.call_read_mesh(store, id, source, out, files));
    store.data_mut().source = None;
    let result = result?;
    let mesh = std::mem::take(&mut store.data_mut().mesh);
    Ok(result.map(|()| mesh.finish()))
}

/// Writes `scene` with format `id` of `guest`: the file's bytes.
#[cfg(wcmp)]
pub(crate) fn write_mesh_with(
    guest: &crate::bindings::exports::gausswerk::plugin::formats::Guest,
    store: &mut engine::Store<State>,
    id: &str,
    scene: &MeshScene,
    room: usize,
) -> engine::Result<Result<Vec<u8>, String>> {
    let state = store.data_mut();
    state.mesh.writing = Some(Catalog::new(scene));
    state.file = FileState::new(room);
    let (scene, output) = (Resource::new_borrow(0), Resource::new_borrow(0));
    let result = engine::now(guest.call_write_mesh(store, id, scene, output))?;
    let file = std::mem::take(&mut store.data_mut().file);
    Ok(result.map(|()| file.output))
}
