//! glTF 2.0 meshes (`.gltf` with external or embedded buffers, and `.glb`),
//! with metallic-roughness PBR materials.
//!
//! Supported extensions: `KHR_texture_transform`,
//! `KHR_materials_emissive_strength`, `KHR_materials_unlit` and
//! `KHR_gaussian_splatting` (splats, read by [`read_gltf_file`] alone), plus
//! `KHR_materials_transmission` approximated as alpha blending (see
//! [`transmission_alpha`]). Files that *require* others (such as Draco
//! compression) are refused; optional ones are left out ([`MeshFile::left_out`]).
//! Animations, skins, cameras and lights are ignored too.

use std::collections::HashMap;
use std::sync::Arc;

use glam::Mat4;
use gltf::json::validation::Checked;
use gltf::mesh::Mode;
use gltf::texture::{MagFilter, MinFilter, WrappingMode};
use gw_core::mesh::{
    AlphaMode, Filter, Material, Mesh, MeshFile, MeshNode, MeshScene, PlacedSplats, Primitive,
    Sampler, TextureRef, Wrap,
};

use super::gltf_splats::{self as splats, SplatPrimitive};
use super::{Resolver, decode_data_uri, percent_decode, read_texture};
use crate::IoError;

const SUPPORTED_REQUIRED: [&str; 4] = [
    "KHR_texture_transform",
    "KHR_materials_emissive_strength",
    "KHR_materials_unlit",
    splats::EXTENSION,
];

/// Splat primitives by mesh and primitive index.
type SplatPrimitives = HashMap<(usize, usize), SplatPrimitive>;

/// Whether `data` is a binary glTF (GLB) file.
pub fn is_glb(data: &[u8]) -> bool {
    data.starts_with(b"glTF")
}

/// Parses and validates `data`, finding its splat primitives too.
/// gltf-json 1.4.1's validation reads a primitive's POSITION accessor
/// before checking it's there, and panics on a file naming one that isn't:
/// the primitives' accessors are checked first.
fn parse(data: &[u8]) -> Result<(gltf::Gltf, SplatPrimitives), IoError> {
    let invalid = |e: gltf::Error| IoError::Invalid(format!("glTF: {e}"));
    let gltf::Gltf { document, blob } =
        gltf::Gltf::from_slice_without_validation(data).map_err(invalid)?;
    let splat_primitives = if is_glb(data) {
        splats::find(&gltf::Glb::from_slice(data).map_err(invalid)?.json)?
    } else {
        splats::find(data)?
    };
    let mut json = document.into_json();
    // Validation refuses attribute names it doesn't know, as the splats' are.
    for &(m, p) in splat_primitives.keys() {
        if let Some(primitive) = json.meshes.get_mut(m).and_then(|m| m.primitives.get_mut(p)) {
            primitive
                .attributes
                .retain(|semantic, _| matches!(semantic, Checked::Valid(_)));
        }
    }
    let accessors = json.accessors.len();
    let missing = json.meshes.iter().flat_map(|m| &m.primitives).any(|p| {
        p.attributes.values().any(|a| a.value() >= accessors)
            || p.indices.is_some_and(|a| a.value() >= accessors)
    }) || splat_primitives
        .values()
        .any(|s| s.attributes.values().any(|&a| a >= accessors));
    if missing {
        return Err(IoError::Invalid(
            "glTF: a mesh names an accessor that isn't there".into(),
        ));
    }
    let document = gltf::Document::from_json(json).map_err(invalid)?;
    Ok((gltf::Gltf { document, blob }, splat_primitives))
}

/// Reads a glTF's meshes, leaving out any splats it has.
pub fn read_gltf(data: &[u8], resolve: Resolver) -> Result<MeshScene, IoError> {
    let file = read_gltf_file(data, resolve)?;
    if file.scene.stats().meshes == 0 {
        return Err(IoError::Invalid("glTF has no triangle meshes".into()));
    }
    Ok(file.scene)
}

/// Reads a glTF's meshes and its splats (`KHR_gaussian_splatting`
/// primitives). Splats of a kernel it doesn't know are left out.
pub fn read_gltf_file(data: &[u8], resolve: Resolver) -> Result<MeshFile, IoError> {
    let (gltf, splat_primitives) = parse(data)?;
    let unsupported: Vec<&str> = gltf
        .extensions_required()
        .filter(|e| !SUPPORTED_REQUIRED.contains(e))
        .collect();
    if !unsupported.is_empty() {
        return Err(IoError::Unsupported(format!(
            "glTF extension(s) {}",
            unsupported.join(", ")
        )));
    }
    let mut left_out = Vec::new();
    for extension in gltf.extensions_used() {
        if SUPPORTED_REQUIRED.contains(&extension) || extension == "KHR_materials_transmission" {
            continue;
        }
        // Exporters write these for nearly every material, and what they
        // refine (a specular tint, clearcoat) or say (metadata) is hardly
        // missed: a warning at every other file would be one nobody reads.
        if extension.starts_with("KHR_materials_") || extension.starts_with("KHR_xmp") {
            log::info!("glTF: ignoring extension {extension}");
        } else {
            left_out.push(format!("glTF extension {extension} isn't supported"));
        }
    }

    let buffers = gltf
        .buffers()
        .map(|buffer| {
            let bytes = match buffer.source() {
                gltf::buffer::Source::Bin => gltf.blob.clone(),
                gltf::buffer::Source::Uri(uri) => load_uri(uri, resolve),
            };
            bytes.ok_or_else(|| {
                IoError::Invalid(format!("glTF buffer {} not found", buffer.index()))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut reader = Reader {
        document: &gltf.document,
        buffers: &buffers,
        resolve,
        images: HashMap::new(),
        materials: HashMap::new(),
        meshes: HashMap::new(),
        default_material: Arc::new(Material::default()),
        splat_primitives: &splat_primitives,
        splats_read: HashMap::new(),
        splats: Vec::new(),
        left_out,
    };

    let mut scene = MeshScene::default();
    let roots: Vec<gltf::Node> = match gltf.default_scene().or_else(|| gltf.scenes().next()) {
        Some(s) => s.nodes().collect(),
        // No scene: show every node that isn't another's child.
        None => {
            let children: Vec<usize> = gltf
                .nodes()
                .flat_map(|n| n.children().map(|c| c.index()))
                .collect();
            gltf.nodes()
                .filter(|n| !children.contains(&n.index()))
                .collect()
        }
    };
    for root in roots {
        reader.add_node(&mut scene, &root, None, Mat4::IDENTITY, 0)?;
    }
    let Reader {
        splats, left_out, ..
    } = reader;
    if splats.is_empty() && scene.nodes.iter().all(|n| n.mesh.is_none()) {
        return Err(IoError::Invalid(
            "glTF has no triangle meshes or splats".into(),
        ));
    }
    Ok(MeshFile {
        splats,
        left_out,
        ..MeshFile::new(scene)
    })
}

/// A `data:` URI's payload, or a file next to the glTF.
fn load_uri(uri: &str, resolve: Resolver) -> Option<Vec<u8>> {
    if uri.starts_with("data:") {
        decode_data_uri(uri)
    } else {
        resolve(&percent_decode(uri))
    }
}

/// Converts glTF objects once each, however often they're used.
struct Reader<'a> {
    document: &'a gltf::Document,
    buffers: &'a [Vec<u8>],
    resolve: Resolver<'a>,
    /// Decoded images by index; `None` if one failed (left out once).
    images: HashMap<usize, Option<Arc<gw_core::mesh::Texture>>>,
    materials: HashMap<usize, Arc<Material>>,
    meshes: HashMap<usize, Arc<Mesh>>,
    default_material: Arc<Material>,
    splat_primitives: &'a SplatPrimitives,
    /// Splat primitives read: where in `splats` each went first (`None`
    /// if it was left out), for the nodes that use it again.
    splats_read: HashMap<(usize, usize), Option<usize>>,
    splats: Vec<PlacedSplats>,
    /// [`MeshFile::left_out`]
    left_out: Vec<String>,
}

/// glTF allows deep hierarchies, but a cycle would recurse forever.
const MAX_DEPTH: usize = 256;

impl Reader<'_> {
    /// Adds `node` and its children; `world`: its parent's transform
    /// in the file's space.
    fn add_node(
        &mut self,
        scene: &mut MeshScene,
        node: &gltf::Node,
        parent: Option<usize>,
        world: Mat4,
        depth: usize,
    ) -> Result<(), IoError> {
        if depth > MAX_DEPTH {
            return Err(IoError::Invalid("glTF node hierarchy too deep".into()));
        }
        let name = node
            .name()
            .map_or_else(|| format!("Node {}", node.index()), str::to_owned);
        let local = Mat4::from_cols_array_2d(&node.transform().matrix());
        let mut out = MeshNode::new(name, parent, local);
        if let Some(extras) = node.extras() {
            read_node_extras(&mut out, extras.get());
        }
        let world = world * local;
        out.mesh = match node.mesh() {
            Some(mesh) => {
                self.add_splats(node, &mesh, world)?;
                self.mesh(&mesh)?
            }
            None => None,
        };
        let index = scene.nodes.len();
        scene.nodes.push(out);
        for child in node.children() {
            self.add_node(scene, &child, Some(index), world, depth + 1)?;
        }
        Ok(())
    }

    /// Places the splat primitives of `mesh`, used by `node`, at `world`.
    fn add_splats(
        &mut self,
        node: &gltf::Node,
        mesh: &gltf::Mesh,
        world: Mat4,
    ) -> Result<(), IoError> {
        let keys: Vec<(usize, usize)> = (0..mesh.primitives().count())
            .map(|p| (mesh.index(), p))
            .filter(|key| self.splat_primitives.contains_key(key))
            .collect();
        let base = node.name().or_else(|| mesh.name()).unwrap_or_default();
        for (n, key) in (1..).zip(&keys) {
            let cloud = match self.splats_read.get(key) {
                Some(&Some(first)) => self.splats[first].cloud.clone(),
                Some(None) => continue,
                None => {
                    let primitive = &self.splat_primitives[key];
                    let left_out = &mut self.left_out;
                    match splats::read(self.document, self.buffers, primitive, left_out) {
                        Ok(cloud) => {
                            self.splats_read.insert(*key, Some(self.splats.len()));
                            cloud
                        }
                        Err(IoError::Unsupported(what)) => {
                            self.left_out.push(format!("{what} aren't supported"));
                            self.splats_read.insert(*key, None);
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
            };
            let name = if keys.len() > 1 && !base.is_empty() {
                format!("{base} {n}")
            } else {
                base.to_owned()
            };
            self.splats.push(PlacedSplats {
                name,
                transform: world,
                cloud,
            });
        }
        Ok(())
    }

    fn mesh(&mut self, mesh: &gltf::Mesh) -> Result<Option<Arc<Mesh>>, IoError> {
        if let Some(m) = self.meshes.get(&mesh.index()) {
            return Ok(Some(m.clone()));
        }
        let mut primitives = Vec::new();
        for primitive in mesh.primitives() {
            if let Some(p) = self.primitive(&primitive)? {
                primitives.push(p);
            }
        }
        if primitives.is_empty() {
            return Ok(None);
        }
        let name = mesh
            .name()
            .map_or_else(|| format!("Mesh {}", mesh.index()), str::to_owned);
        let mesh_out = Arc::new(Mesh::new(name, primitives));
        self.meshes.insert(mesh.index(), mesh_out.clone());
        Ok(Some(mesh_out))
    }

    fn primitive(&mut self, primitive: &gltf::Primitive) -> Result<Option<Primitive>, IoError> {
        let buffers = self.buffers;
        let reader = primitive.reader(|b| buffers.get(b.index()).map(Vec::as_slice));
        let Some(positions) = reader.read_positions() else {
            return Ok(None);
        };
        let positions: Vec<[f32; 3]> = positions.collect();
        let n = positions.len() as u32;
        let indices: Vec<u32> = match reader.read_indices() {
            Some(indices) => indices.into_u32().collect(),
            None => (0..n).collect(),
        };
        let indices = match primitive.mode() {
            Mode::Triangles => indices,
            Mode::TriangleStrip => strip_to_list(&indices),
            Mode::TriangleFan => fan_to_list(&indices),
            // Points and lines aren't drawn.
            _ => return Ok(None),
        };
        let normals = reader.read_normals().map(|n| n.collect());
        let material = self.material(&primitive.material());
        let mut out = Primitive::new(positions, normals, indices, material);
        for (set, uvs) in (0..).zip(&mut out.uvs) {
            *uvs = reader
                .read_tex_coords(set)
                .map(|t| t.into_f32().collect())
                .filter(|t: &Vec<_>| t.len() == n as usize);
        }
        out.colors = reader
            .read_colors(0)
            .map(|c| c.into_rgba_f32().collect())
            .filter(|c: &Vec<_>| c.len() == n as usize);
        out.tangents = reader
            .read_tangents()
            .map(|t| t.collect())
            .filter(|t: &Vec<_>| t.len() == n as usize);
        Ok(Some(out))
    }

    fn material(&mut self, material: &gltf::Material) -> Arc<Material> {
        let Some(index) = material.index() else {
            return self.default_material.clone();
        };
        if let Some(m) = self.materials.get(&index) {
            return m.clone();
        }
        let pbr = material.pbr_metallic_roughness();
        let emissive_strength = material.emissive_strength().unwrap_or(1.0);
        let mut alpha_mode = match material.alpha_mode() {
            gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
            gltf::material::AlphaMode::Mask => {
                AlphaMode::Mask(material.alpha_cutoff().unwrap_or(0.5))
            }
            gltf::material::AlphaMode::Blend => AlphaMode::Blend,
        };
        let mut base_color = pbr.base_color_factor();
        let transmission = material
            .transmission()
            .map_or(0.0, |t| t.transmission_factor().clamp(0.0, 1.0));
        // Masked materials keep their cutout: as alpha is also what the cutout
        // tests, lowering it would cut the glass away.
        if transmission > 0.0 && !matches!(alpha_mode, AlphaMode::Mask(_)) {
            base_color[3] *= transmission_alpha(transmission, pbr.roughness_factor());
            alpha_mode = AlphaMode::Blend;
        }
        let out = Arc::new(Material {
            name: material
                .name()
                .map_or_else(|| format!("Material {index}"), str::to_owned),
            base_color,
            base_color_texture: pbr.base_color_texture().and_then(|t| self.texture(&t)),
            metallic: pbr.metallic_factor(),
            roughness: pbr.roughness_factor(),
            metallic_roughness_texture: pbr
                .metallic_roughness_texture()
                .and_then(|t| self.texture(&t)),
            normal_texture: material.normal_texture().and_then(|t| {
                let mut r = self.texture_ref(t.texture(), t.tex_coord(), None)?;
                r.uv_set = t.tex_coord();
                Some(r)
            }),
            normal_scale: material.normal_texture().map_or(1.0, |t| t.scale()),
            occlusion_texture: material
                .occlusion_texture()
                .and_then(|t| self.texture_ref(t.texture(), t.tex_coord(), None)),
            occlusion_strength: material.occlusion_texture().map_or(1.0, |t| t.strength()),
            emissive: material.emissive_factor().map(|c| c * emissive_strength),
            emissive_texture: material.emissive_texture().and_then(|t| self.texture(&t)),
            alpha_mode,
            double_sided: material.double_sided(),
            unlit: material.unlit(),
            ..Default::default()
        });
        self.materials.insert(index, out.clone());
        out
    }

    fn texture(&mut self, info: &gltf::texture::Info) -> Option<TextureRef> {
        let transform = info.texture_transform();
        let uv_set = transform
            .as_ref()
            .and_then(|t| t.tex_coord())
            .unwrap_or(info.tex_coord());
        self.texture_ref(info.texture(), uv_set, transform)
    }

    fn texture_ref(
        &mut self,
        texture: gltf::Texture,
        uv_set: u32,
        transform: Option<gltf::texture::TextureTransform>,
    ) -> Option<TextureRef> {
        let image = self.image(&texture.source())?;
        let s = texture.sampler();
        let wrap = |w| match w {
            WrappingMode::ClampToEdge => Wrap::ClampToEdge,
            WrappingMode::MirroredRepeat => Wrap::MirroredRepeat,
            WrappingMode::Repeat => Wrap::Repeat,
        };
        let (min, mip) = match s.min_filter() {
            Some(MinFilter::Nearest) | Some(MinFilter::NearestMipmapNearest) => {
                (Filter::Nearest, Filter::Nearest)
            }
            Some(MinFilter::NearestMipmapLinear) => (Filter::Nearest, Filter::Linear),
            Some(MinFilter::LinearMipmapNearest) => (Filter::Linear, Filter::Nearest),
            _ => (Filter::Linear, Filter::Linear),
        };
        let sampler = Sampler {
            wrap_u: wrap(s.wrap_s()),
            wrap_v: wrap(s.wrap_t()),
            mag: match s.mag_filter() {
                Some(MagFilter::Nearest) => Filter::Nearest,
                _ => Filter::Linear,
            },
            min,
            mip,
        };
        let transform = transform.map_or(TextureRef::IDENTITY_TRANSFORM, |t| {
            // KHR_texture_transform: translation · rotation · scale.
            let [ox, oy] = t.offset();
            let [sx, sy] = t.scale();
            let (sin, cos) = t.rotation().sin_cos();
            [[cos * sx, -sin * sx], [sin * sy, cos * sy], [ox, oy]]
        });
        Some(TextureRef {
            texture: image,
            sampler,
            uv_set: uv_set.min(1),
            transform,
        })
    }

    fn image(&mut self, image: &gltf::Image) -> Option<Arc<gw_core::mesh::Texture>> {
        if let Some(t) = self.images.get(&image.index()) {
            return t.clone();
        }
        let mut name = image
            .name()
            .map_or_else(|| format!("Image {}", image.index()), str::to_owned);
        let bytes = match image.source() {
            gltf::image::Source::View { view, .. } => {
                let buffer = self.buffers.get(view.buffer().index())?;
                buffer
                    .get(view.offset()..view.offset() + view.length())
                    .map(<[u8]>::to_vec)
            }
            gltf::image::Source::Uri { uri, .. } => {
                let bytes = load_uri(uri, self.resolve);
                if bytes.is_none() && !uri.starts_with("data:") {
                    // The file's to be looked for, not the image.
                    name = percent_decode(uri);
                }
                bytes
            }
        };
        let texture = read_texture(&name, bytes, &mut self.left_out);
        self.images.insert(image.index(), texture.clone());
        texture
    }
}

/// The opacity that stands in for `KHR_materials_transmission`, which would
/// need the scene behind the surface (blurred by its roughness) to render.
/// Fully transmissive clear glass becomes 15 % opaque, fully rough (frosted)
/// glass 60 %, so frosting still hides most of what's behind it.
fn transmission_alpha(transmission: f32, roughness: f32) -> f32 {
    1.0 - transmission * (0.85 - 0.45 * roughness.clamp(0.0, 1.0))
}

/// Applies the node settings that [`super::gltf_write`] keeps in a node's
/// `extras` (visibility, tint, opacity). Anything else there is ignored.
fn read_node_extras(node: &mut MeshNode, extras: &str) {
    let Ok(serde_json::Value::Object(extras)) = serde_json::from_str(extras) else {
        return;
    };
    let Some(ours) = extras.get(super::gltf_write::EXTRAS_KEY) else {
        return;
    };
    if let Some(visible) = ours["visible"].as_bool() {
        node.visible = visible;
    }
    if let Ok(tint) = serde_json::from_value::<[f32; 9]>(ours["tint"].clone()) {
        node.tint = glam::Mat3::from_cols_array(&tint);
    }
    if let Some(opacity) = ours["opacity"].as_f64() {
        node.opacity = opacity as f32;
    }
}

/// Triangle strip indices as a triangle list, keeping the winding.
fn strip_to_list(strip: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    for i in 0..strip.len().saturating_sub(2) {
        let (a, b, c) = (strip[i], strip[i + 1], strip[i + 2]);
        if i % 2 == 0 {
            out.extend([a, b, c]);
        } else {
            out.extend([b, a, c]);
        }
    }
    out
}

/// Triangle fan indices as a triangle list.
fn fan_to_list(fan: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    for i in 1..fan.len().saturating_sub(1) {
        out.extend([fan[0], fan[i], fan[i + 1]]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GLB holding one triangle with a red, double-sided material, under
    /// a parent node that moves it up by 2.
    pub(super) fn triangle_glb() -> Vec<u8> {
        triangle_glb_with(
            r#"{"name": "red", "doubleSided": true,
                "pbrMetallicRoughness": {"baseColorFactor": [1, 0, 0, 1], "metallicFactor": 0.25},
                "emissiveFactor": [1, 1, 1],
                "extensions": {"KHR_materials_emissive_strength": {"emissiveStrength": 3}}}"#,
            r#"["KHR_materials_emissive_strength"]"#,
        )
    }

    /// [`triangle_glb`] with another material and `extensionsUsed` (JSON).
    fn triangle_glb_with(material: &str, extensions_used: &str) -> Vec<u8> {
        let mut bin: Vec<u8> = Vec::new();
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend(v.to_le_bytes());
        }
        for i in [0u16, 1, 2, 0] {
            // The fourth index pads to 4 bytes.
            bin.extend(i.to_le_bytes());
        }
        let json = r#"{
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [
                {"name": "parent", "translation": [0, 2, 0], "children": [1]},
                {"name": "tri", "mesh": 0}
            ],
            "meshes": [{"name": "m", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]}],
            "materials": [MATERIAL],
            "extensionsUsed": EXTENSIONS,
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                 "min": [0, 0, 0], "max": [1, 1, 0]},
                {"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"}
            ],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": 36, "byteLength": 6}
            ],
            "buffers": [{"byteLength": 44}]
        }"#
        .replace("MATERIAL", material)
        .replace("EXTENSIONS", extensions_used);
        let mut json = json.into_bytes();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut glb = Vec::new();
        glb.extend(b"glTF");
        glb.extend(2u32.to_le_bytes());
        glb.extend((total as u32).to_le_bytes());
        glb.extend((json.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(&json);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(&bin);
        glb
    }

    #[test]
    fn reads_glb_hierarchy_and_material() {
        let data = triangle_glb();
        assert!(is_glb(&data));
        let scene = read_gltf(&data, &crate::mesh::no_files).unwrap();
        assert_eq!(scene.nodes.len(), 2);
        assert_eq!(scene.nodes[1].parent, Some(0));
        let (min, max) = scene.bounds(Mat4::IDENTITY).unwrap();
        assert_eq!(min.y, 2.0);
        assert_eq!(max.y, 3.0);
        let p = &scene.nodes[1].mesh.as_ref().unwrap().primitives[0];
        assert_eq!(p.indices, [0, 1, 2]);
        assert_eq!(p.normals[0], [0.0, 0.0, 1.0]);
        let m = &p.material;
        assert_eq!(m.name, "red");
        assert_eq!(m.base_color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(m.metallic, 0.25);
        assert!(m.double_sided);
        assert_eq!(m.emissive, [3.0; 3]);
    }

    /// Extensions that only refine a material aren't worth a warning.
    #[test]
    fn what_isnt_supported_is_left_out() {
        let data = triangle_glb_with(
            r#"{"name": "red"}"#,
            r#"["KHR_materials_specular", "EXT_mesh_gpu_instancing"]"#,
        );
        let file = read_gltf_file(&data, &crate::mesh::no_files).unwrap();
        assert_eq!(
            file.left_out,
            ["glTF extension EXT_mesh_gpu_instancing isn't supported"]
        );
    }

    #[test]
    fn transmission_becomes_blending() {
        // As Blender exports frosted glass.
        let data = triangle_glb_with(
            r#"{"name": "glass",
                "pbrMetallicRoughness": {"baseColorFactor": [0.9, 0.9, 0.9, 1], "roughnessFactor": 0.4},
                "extensions": {"KHR_materials_transmission": {"transmissionFactor": 1}}}"#,
            r#"["KHR_materials_transmission"]"#,
        );
        let scene = read_gltf(&data, &crate::mesh::no_files).unwrap();
        let m = &scene.nodes[1].mesh.as_ref().unwrap().primitives[0].material;
        assert_eq!(m.alpha_mode, AlphaMode::Blend);
        assert!((m.base_color[3] - 0.33).abs() < 1e-5, "{}", m.base_color[3]);
        assert_eq!(m.base_color[..3], [0.9; 3]);
        assert!(transmission_alpha(1.0, 0.0) < transmission_alpha(1.0, 1.0));
        assert_eq!(transmission_alpha(0.0, 0.5), 1.0);
    }

    #[test]
    fn strips_and_fans_become_lists() {
        assert_eq!(strip_to_list(&[0, 1, 2, 3]), [0, 1, 2, 2, 1, 3]);
        assert_eq!(fan_to_list(&[0, 1, 2, 3]), [0, 1, 2, 0, 2, 3]);
    }
}
