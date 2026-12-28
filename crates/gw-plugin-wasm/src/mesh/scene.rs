//! A scene of meshes a plugin reads (`mesh-scene`), numbered as it would have
//! built it: a layer's, or the one a mesh format writes.

use std::collections::HashMap;
use std::sync::Arc;

use gw_plugin_api::gw_core::mesh::{Id, Material, Mesh, MeshScene, Primitive, Texture};

use super::material::MaterialCopy;
use crate::bindings::gausswerk::plugin::mesh_io::{self as wit, HostMeshScene};
use crate::engine::{self, Resource};
use crate::host::{State, span};

/// The host's side of a `mesh-scene` handle, numbered as a plugin reads it: its meshes,
/// materials and textures each once, however many nodes or materials use
/// them.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Catalog {
    nodes: Vec<wit::Node>,
    world: Vec<f32>,
    visible: Vec<bool>,
    meshes: Vec<Arc<Mesh>>,
    /// Each mesh's primitives' material numbers.
    materials_of: Vec<Vec<u32>>,
    materials: Vec<MaterialCopy>,
    textures: Vec<Arc<Texture>>,
}

impl Catalog {
    #[expect(
        clippy::excessive_nesting,
        reason = "a node's mesh and its materials are each numbered as they're met"
    )]
    pub(crate) fn new(scene: &MeshScene) -> Self {
        let mut catalog = Self {
            nodes: Vec::with_capacity(scene.nodes.len()),
            world: scene
                .resolve()
                .iter()
                .flat_map(|r| r.matrix.to_cols_array())
                .collect(),
            visible: scene.nodes.iter().map(|n| n.visible).collect(),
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
                                let copy = catalog.material(m, &mut texture_numbers);
                                catalog.materials.push(copy);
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
    fn material(&mut self, m: &Material, numbers: &mut HashMap<Id, u32>) -> MaterialCopy {
        MaterialCopy::read(m, |texture| {
            *numbers.entry(texture.id).or_insert_with(|| {
                self.textures.push(Arc::clone(texture));
                self.textures.len() as u32 - 1
            })
        })
    }

    fn primitive(&self, mesh: u32, primitive: u32) -> Option<&Primitive> {
        self.meshes
            .get(mesh as usize)?
            .primitives
            .get(primitive as usize)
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

impl State {
    /// `f` with `scene`.
    fn with_scene<R>(
        &self,
        scene: &Resource<Catalog>,
        f: impl FnOnce(&Catalog) -> R,
    ) -> engine::Result<R> {
        Ok(f(self.table.get(scene)?))
    }
}

impl HostMeshScene for State {
    fn nodes(&mut self, scene: Resource<Catalog>) -> engine::Result<Vec<wit::Node>> {
        self.with_scene(&scene, |c| c.nodes.clone())
    }

    fn world_transforms(&mut self, scene: Resource<Catalog>) -> engine::Result<Vec<f32>> {
        self.with_scene(&scene, |c| c.world.clone())
    }

    fn visible(&mut self, scene: Resource<Catalog>) -> engine::Result<Vec<bool>> {
        self.with_scene(&scene, |c| c.visible.clone())
    }

    fn meshes(&mut self, scene: Resource<Catalog>) -> engine::Result<Vec<wit::MeshInfo>> {
        self.with_scene(&scene, |c| {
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

    fn materials(
        &mut self,
        scene: Resource<Catalog>,
    ) -> engine::Result<Vec<Resource<MaterialCopy>>> {
        let materials = self.with_scene(&scene, |c| c.materials.clone())?;
        let handles = materials.into_iter().map(|m| Ok(self.table.push(m)?));
        handles.collect()
    }

    fn texture_count(&mut self, scene: Resource<Catalog>) -> engine::Result<u32> {
        self.with_scene(&scene, |c| c.textures.len() as u32)
    }

    fn texture(
        &mut self,
        scene: Resource<Catalog>,
        index: u32,
    ) -> engine::Result<Option<wit::Texture>> {
        self.with_scene(&scene, |c| {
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
        scene: Resource<Catalog>,
        mesh: u32,
        primitive: u32,
        start: u32,
        count: u32,
    ) -> engine::Result<wit::Vertices> {
        self.with_scene(&scene, |c| {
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
        scene: Resource<Catalog>,
        mesh: u32,
        primitive: u32,
        start: u32,
        count: u32,
    ) -> engine::Result<Vec<u32>> {
        self.with_scene(&scene, |c| {
            let Some(p) = c.primitive(mesh, primitive) else {
                return Vec::new();
            };
            let span = span(start, count, p.triangle_count());
            p.indices[span.start * 3..span.end * 3].to_vec()
        })
    }

    fn drop(&mut self, scene: Resource<Catalog>) -> engine::Result<()> {
        self.table.delete(scene)?;
        Ok(())
    }
}
