//! Binary glTF (GLB) writer for whole mesh scenes: the node hierarchy,
//! materials and their textures (as PNG), so a scene reads back as it was,
//! and beside them splat clouds, each a node of its own.
//!
//! What glTF has no place for (hidden nodes, node tints and opacity) goes
//! into each node's `extras`, which [`super::gltf::read_gltf`] reads back
//! and other tools ignore.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::sync::Arc;

use glam::{Mat3, Mat4};
use gw_core::SplatCloud;
use gw_core::mesh::{
    AlphaMode, Filter, Id, Material, Mesh, MeshFile, MeshScene, Primitive, Sampler, Texture,
    TextureRef, Wrap,
};
use serde_json::{Map, Value, json};

use super::gltf_splats::{self as splats, SplatPart};
use crate::IoError;

/// The key in a node's `extras` holding Gausswerk's own node settings.
pub(crate) const EXTRAS_KEY: &str = "gausswerk";

/// Writes `scene` as GLB: every node (hidden ones too, flagged in `extras`)
/// with its transform, and every mesh, material and texture it uses.
pub fn write_scene_glb(scene: &MeshScene, out: &mut impl Write) -> std::io::Result<()> {
    write_glb(scene, &[], out).map_err(|e| match e {
        IoError::Io(e) => e,
        e => std::io::Error::other(e.to_string()),
    })
}

/// Writes `file` as GLB: its meshes as [`write_scene_glb`] does, and after
/// them each of its splat clouds as a root node of a splat primitive
/// (`KHR_gaussian_splatting`; see [`super::write_splats_glb`]), named and
/// placed as the cloud is. Clouds with no splat to write are left out.
pub fn write_file_glb(file: &MeshFile, out: &mut impl Write) -> Result<(), IoError> {
    let splats: Vec<_> = file
        .splats
        .iter()
        .map(|s| (s.name.as_str(), s.transform, &s.cloud))
        .collect();
    write_glb(&file.scene, &splats, out)
}

/// [`write_file_glb`], the splats as (name, transform, cloud).
pub(super) fn write_glb(
    scene: &MeshScene,
    splats: &[(&str, Mat4, &SplatCloud)],
    out: &mut impl Write,
) -> Result<(), IoError> {
    let mut w = Writer::default();
    let mut nodes = Vec::with_capacity(scene.nodes.len());
    for node in &scene.nodes {
        let mut json = Map::new();
        json.insert("name".into(), node.name.clone().into());
        if node.local != Mat4::IDENTITY {
            json.insert("matrix".into(), json!(node.local.to_cols_array()));
        }
        if let Some(mesh) = &node.mesh
            && let Some(index) = w.mesh(mesh)?
        {
            json.insert("mesh".into(), index.into());
        }
        let children: Vec<usize> = scene.children(Some(nodes.len())).collect();
        if !children.is_empty() {
            json.insert("children".into(), json!(children));
        }
        let mut extras = Map::new();
        if !node.visible {
            extras.insert("visible".into(), false.into());
        }
        if node.tint != Mat3::IDENTITY {
            extras.insert("tint".into(), json!(node.tint.to_cols_array()));
        }
        if node.opacity != 1.0 {
            extras.insert("opacity".into(), node.opacity.into());
        }
        if !extras.is_empty() {
            json.insert("extras".into(), json!({ EXTRAS_KEY: extras }));
        }
        nodes.push(Value::Object(json));
    }
    let mut roots: Vec<usize> = scene.children(None).collect();

    // The splats' data goes after the meshes', streamed rather than copied
    // into `bin`: clouds are gigabytes.
    w.bin.resize(w.bin.len().next_multiple_of(4), 0);
    let parts: Vec<_> = splats
        .iter()
        .filter_map(|&(name, transform, cloud)| Some((name, transform, SplatPart::new(cloud)?)))
        .collect();
    let mut bin_len = w.bin.len();
    for (name, transform, part) in &parts {
        let primitive = part.primitive(bin_len, &mut w.views, &mut w.accessors);
        bin_len += part.len();
        w.meshes.push(json!({ "primitives": [primitive] }));
        let mut node = Map::new();
        if !name.is_empty() {
            node.insert("name".into(), (*name).into());
        }
        if *transform != Mat4::IDENTITY {
            node.insert("matrix".into(), json!(transform.to_cols_array()));
        }
        node.insert("mesh".into(), (w.meshes.len() - 1).into());
        roots.push(nodes.len());
        nodes.push(Value::Object(node));
        w.extensions.insert(splats::EXTENSION);
    }

    let mut root = Map::new();
    root.insert(
        "asset".into(),
        json!({"version": "2.0", "generator": "Gausswerk"}),
    );
    root.insert("scene".into(), 0.into());
    root.insert("scenes".into(), json!([{ "nodes": roots }]));
    let Writer {
        bin,
        views,
        accessors,
        images,
        samplers,
        textures,
        materials,
        meshes,
        extensions,
        ..
    } = w;
    for (key, list) in [
        ("nodes", nodes),
        ("meshes", meshes),
        ("materials", materials),
        ("textures", textures),
        ("samplers", samplers),
        ("images", images),
        ("accessors", accessors),
        ("bufferViews", views),
    ] {
        // glTF forbids empty arrays.
        if !list.is_empty() {
            root.insert(key.into(), Value::Array(list));
        }
    }
    if bin_len > 0 {
        root.insert("buffers".into(), json!([{ "byteLength": bin_len }]));
    }
    if !extensions.is_empty() {
        root.insert("extensionsUsed".into(), json!(extensions));
    }
    let json = serde_json::to_vec(&Value::Object(root)).map_err(std::io::Error::other)?;

    let json_len = json.len().next_multiple_of(4);
    let total = 12 + 8 + json_len + if bin_len > 0 { 8 + bin_len } else { 0 };
    let total =
        u32::try_from(total).map_err(|_| IoError::Unsupported("glTF files over 4 GiB".into()))?;
    out.write_all(b"glTF")?;
    out.write_all(&2u32.to_le_bytes())?;
    out.write_all(&total.to_le_bytes())?;
    out.write_all(&(json_len as u32).to_le_bytes())?;
    out.write_all(b"JSON")?;
    out.write_all(&json)?;
    // The JSON chunk is padded with spaces; the binary one needs none, its
    // parts all being multiples of 4.
    out.write_all(&b"   "[..json_len - json.len()])?;
    if bin_len > 0 {
        out.write_all(&(bin_len as u32).to_le_bytes())?;
        out.write_all(b"BIN\0")?;
        out.write_all(&bin)?;
        for (_, _, part) in &parts {
            part.write_data(out)?;
        }
    }
    Ok(())
}

/// Where [`super::gltf::read_gltf`] puts what [`write_scene_glb`] writes of
/// `scene`, per node: its index as read back, and per primitive of its mesh
/// that index in the mesh read back (`None`: not written, having no
/// triangles). The writer lists the nodes in `scene`'s order, but the
/// reader adds them depth first from the roots, which is another order
/// where a child comes before a later node's sibling. `None` for a node no
/// root leads to (read back by no one).
pub(crate) fn read_back_places(scene: &MeshScene) -> Vec<Option<(usize, Vec<Option<usize>>)>> {
    let mut places = vec![None; scene.nodes.len()];
    let mut next = 0;
    // Depth first, children in order: a stack of what's left to visit,
    // with each node's children pushed in reverse.
    let mut stack: Vec<usize> = scene.children(None).collect();
    stack.reverse();
    while let Some(n) = stack.pop() {
        let primitives = scene.nodes[n].mesh.as_ref().map_or_else(Vec::new, |mesh| {
            let mut kept = 0;
            let place = |p: &Primitive| {
                written(p).then(|| {
                    kept += 1;
                    kept - 1
                })
            };
            mesh.primitives.iter().map(place).collect()
        });
        places[n] = Some((next, primitives));
        next += 1;
        let first = stack.len();
        stack.extend(scene.children(Some(n)));
        stack[first..].reverse();
    }
    places
}

/// Whether `p` is written (with no triangles, it's left out).
fn written(p: &Primitive) -> bool {
    !p.positions.is_empty() && !p.indices.is_empty()
}

/// Writes a GLB file: the header, the JSON chunk and (if not empty) the
/// binary chunk, each padded to 4 bytes.
pub(crate) fn write_glb_container(
    json: &[u8],
    bin: &[u8],
    out: &mut impl Write,
) -> std::io::Result<()> {
    let json_len = json.len().next_multiple_of(4);
    let bin_len = bin.len().next_multiple_of(4);
    let total = 12 + 8 + json_len + if bin.is_empty() { 0 } else { 8 + bin_len };
    let total = u32::try_from(total)
        .map_err(|_| std::io::Error::other("mesh too large for one GLB file (over 4 GB)"))?;
    out.write_all(b"glTF")?;
    out.write_all(&2u32.to_le_bytes())?;
    out.write_all(&total.to_le_bytes())?;
    out.write_all(&(json_len as u32).to_le_bytes())?;
    out.write_all(b"JSON")?;
    out.write_all(json)?;
    // The JSON chunk is padded with spaces, the binary one with zeros.
    out.write_all(&b"   "[..json_len - json.len()])?;
    if !bin.is_empty() {
        out.write_all(&(bin_len as u32).to_le_bytes())?;
        out.write_all(b"BIN\0")?;
        out.write_all(bin)?;
        out.write_all(&[0; 3][..bin_len - bin.len()])?;
    }
    Ok(())
}

/// glTF's numbers for buffer targets, component types and samplers.
mod gl {
    pub(super) const ARRAY_BUFFER: u32 = 34962;
    pub(super) const ELEMENT_ARRAY_BUFFER: u32 = 34963;
    pub(super) const FLOAT: u32 = 5126;
    pub(super) const UNSIGNED_INT: u32 = 5125;
    pub(super) const NEAREST: u32 = 9728;
    pub(super) const LINEAR: u32 = 9729;
    pub(super) const NEAREST_MIPMAP_NEAREST: u32 = 9984;
    pub(super) const LINEAR_MIPMAP_NEAREST: u32 = 9985;
    pub(super) const NEAREST_MIPMAP_LINEAR: u32 = 9986;
    pub(super) const LINEAR_MIPMAP_LINEAR: u32 = 9987;
    pub(super) const CLAMP_TO_EDGE: u32 = 33071;
    pub(super) const MIRRORED_REPEAT: u32 = 33648;
    pub(super) const REPEAT: u32 = 10497;
}

/// The glTF arrays being built, and what has been added to them already
/// (meshes, materials and images are shared, so each is written once).
#[derive(Default)]
struct Writer {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    images: Vec<Value>,
    samplers: Vec<Value>,
    textures: Vec<Value>,
    materials: Vec<Value>,
    meshes: Vec<Value>,
    extensions: BTreeSet<&'static str>,
    image_index: HashMap<Id, usize>,
    sampler_index: HashMap<Sampler, usize>,
    texture_index: HashMap<(usize, usize), usize>,
    material_index: HashMap<Id, usize>,
    mesh_index: HashMap<Id, Option<usize>>,
}

impl Writer {
    /// Appends `data` to the binary chunk as a buffer view.
    fn view(&mut self, data: &[u8], target: Option<u32>) -> usize {
        // Accessors need their data aligned to the component size (4).
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let mut view = json!({
            "buffer": 0,
            "byteOffset": self.bin.len(),
            "byteLength": data.len(),
        });
        if let Some(target) = target {
            view["target"] = target.into();
        }
        self.bin.extend_from_slice(data);
        self.views.push(view);
        self.views.len() - 1
    }

    /// Adds a buffer view of `data` and an accessor reading it.
    fn accessor<T: bytemuck::Pod>(&mut self, data: &[T], kind: &str, component: u32) -> usize {
        let target = if kind == "SCALAR" {
            gl::ELEMENT_ARRAY_BUFFER
        } else {
            gl::ARRAY_BUFFER
        };
        let view = self.view(bytemuck::cast_slice(data), Some(target));
        let per_item = match kind {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            _ => 4,
        };
        let count = std::mem::size_of_val(data) / 4 / per_item;
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": component,
            "count": count,
            "type": kind,
        }));
        self.accessors.len() - 1
    }

    fn mesh(&mut self, mesh: &Arc<Mesh>) -> std::io::Result<Option<usize>> {
        if let Some(&index) = self.mesh_index.get(&mesh.id) {
            return Ok(index);
        }
        let mut primitives = Vec::new();
        for p in &mesh.primitives {
            if let Some(p) = self.primitive(p)? {
                primitives.push(p);
            }
        }
        let index = (!primitives.is_empty()).then(|| {
            self.meshes
                .push(json!({ "name": mesh.name, "primitives": primitives }));
            self.meshes.len() - 1
        });
        self.mesh_index.insert(mesh.id, index);
        Ok(index)
    }

    fn primitive(&mut self, p: &Primitive) -> std::io::Result<Option<Value>> {
        if !written(p) {
            return Ok(None);
        }
        let mut attributes = Map::new();
        let position = self.accessor(&p.positions, "VEC3", gl::FLOAT);
        // glTF requires the bounds of positions.
        self.accessors[position]["min"] = json!(p.min.to_array());
        self.accessors[position]["max"] = json!(p.max.to_array());
        attributes.insert("POSITION".into(), position.into());
        attributes.insert(
            "NORMAL".into(),
            self.accessor(&p.normals, "VEC3", gl::FLOAT).into(),
        );
        for (set, uvs) in p.uvs.iter().enumerate() {
            if let Some(uvs) = uvs {
                attributes.insert(
                    format!("TEXCOORD_{set}"),
                    self.accessor(uvs, "VEC2", gl::FLOAT).into(),
                );
            }
        }
        if let Some(colors) = &p.colors {
            attributes.insert(
                "COLOR_0".into(),
                self.accessor(colors, "VEC4", gl::FLOAT).into(),
            );
        }
        if let Some(tangents) = &p.tangents {
            attributes.insert(
                "TANGENT".into(),
                self.accessor(tangents, "VEC4", gl::FLOAT).into(),
            );
        }
        let indices = self.accessor(&p.indices, "SCALAR", gl::UNSIGNED_INT);
        let material = self.material(&p.material)?;
        Ok(Some(json!({
            "attributes": attributes,
            "indices": indices,
            "material": material,
        })))
    }

    fn material(&mut self, m: &Arc<Material>) -> std::io::Result<usize> {
        if let Some(&index) = self.material_index.get(&m.id) {
            return Ok(index);
        }
        let mut pbr = Map::new();
        pbr.insert("baseColorFactor".into(), json!(m.base_color));
        pbr.insert("metallicFactor".into(), m.metallic.into());
        pbr.insert("roughnessFactor".into(), m.roughness.into());
        if let Some(t) = &m.base_color_texture {
            pbr.insert("baseColorTexture".into(), self.texture_info(t)?);
        }
        if let Some(t) = &m.metallic_roughness_texture {
            pbr.insert("metallicRoughnessTexture".into(), self.texture_info(t)?);
        }
        let mut json = Map::new();
        json.insert("name".into(), m.name.clone().into());
        json.insert("pbrMetallicRoughness".into(), Value::Object(pbr));
        if let Some(t) = &m.normal_texture {
            let mut info = self.texture_info(t)?;
            info["scale"] = m.normal_scale.into();
            json.insert("normalTexture".into(), info);
        }
        if let Some(t) = &m.occlusion_texture {
            let mut info = self.texture_info(t)?;
            info["strength"] = m.occlusion_strength.into();
            json.insert("occlusionTexture".into(), info);
        }
        let mut extensions = Map::new();
        // glTF clamps the emissive factor to 0–1; brighter goes into a strength.
        let strength = m.emissive.into_iter().fold(1.0f32, f32::max);
        if m.emissive != [0.0; 3] {
            json.insert(
                "emissiveFactor".into(),
                json!(m.emissive.map(|c| c / strength)),
            );
        }
        if strength > 1.0 {
            extensions.insert(
                "KHR_materials_emissive_strength".into(),
                json!({ "emissiveStrength": strength }),
            );
            self.extensions.insert("KHR_materials_emissive_strength");
        }
        if let Some(t) = &m.emissive_texture {
            json.insert("emissiveTexture".into(), self.texture_info(t)?);
        }
        match m.alpha_mode {
            AlphaMode::Opaque => {}
            AlphaMode::Mask(cutoff) => {
                json.insert("alphaMode".into(), "MASK".into());
                json.insert("alphaCutoff".into(), cutoff.into());
            }
            AlphaMode::Blend => {
                json.insert("alphaMode".into(), "BLEND".into());
            }
        }
        if m.double_sided {
            json.insert("doubleSided".into(), true.into());
        }
        if m.unlit {
            extensions.insert("KHR_materials_unlit".into(), json!({}));
            self.extensions.insert("KHR_materials_unlit");
        }
        if !extensions.is_empty() {
            json.insert("extensions".into(), Value::Object(extensions));
        }
        self.materials.push(Value::Object(json));
        let index = self.materials.len() - 1;
        self.material_index.insert(m.id, index);
        Ok(index)
    }

    /// A material's reference to a texture (`textureInfo`).
    fn texture_info(&mut self, t: &TextureRef) -> std::io::Result<Value> {
        let image = self.image(&t.texture)?;
        let sampler = self.sampler(t.sampler);
        let index = *self
            .texture_index
            .entry((image, sampler))
            .or_insert_with(|| {
                self.textures
                    .push(json!({ "source": image, "sampler": sampler }));
                self.textures.len() - 1
            });
        let mut info = json!({ "index": index, "texCoord": t.uv_set });
        if t.transform != TextureRef::IDENTITY_TRANSFORM {
            // The inverse of what the reader builds: translation · rotation · scale.
            let [[a, b], [c, d], offset] = t.transform;
            let (sx, sy) = (a.hypot(b), c.hypot(d));
            let rotation = (-b).atan2(a);
            info["extensions"] = json!({ "KHR_texture_transform": {
                "offset": offset,
                "rotation": rotation,
                "scale": [sx, sy],
            }});
            self.extensions.insert("KHR_texture_transform");
        }
        Ok(info)
    }

    fn sampler(&mut self, s: Sampler) -> usize {
        if let Some(&index) = self.sampler_index.get(&s) {
            return index;
        }
        let wrap = |w| match w {
            Wrap::Repeat => gl::REPEAT,
            Wrap::MirroredRepeat => gl::MIRRORED_REPEAT,
            Wrap::ClampToEdge => gl::CLAMP_TO_EDGE,
        };
        let mag = match s.mag {
            Filter::Nearest => gl::NEAREST,
            Filter::Linear => gl::LINEAR,
        };
        let min = match (s.min, s.mip) {
            (Filter::Nearest, Filter::Nearest) => gl::NEAREST_MIPMAP_NEAREST,
            (Filter::Nearest, Filter::Linear) => gl::NEAREST_MIPMAP_LINEAR,
            (Filter::Linear, Filter::Nearest) => gl::LINEAR_MIPMAP_NEAREST,
            (Filter::Linear, Filter::Linear) => gl::LINEAR_MIPMAP_LINEAR,
        };
        self.samplers.push(json!({
            "magFilter": mag,
            "minFilter": min,
            "wrapS": wrap(s.wrap_u),
            "wrapT": wrap(s.wrap_v),
        }));
        let index = self.samplers.len() - 1;
        self.sampler_index.insert(s, index);
        index
    }

    /// Adds `texture` as a PNG image (once).
    fn image(&mut self, texture: &Arc<Texture>) -> std::io::Result<usize> {
        if let Some(&index) = self.image_index.get(&texture.id) {
            return Ok(index);
        }
        let png = encode_png(texture)?;
        let view = self.view(&png, None);
        self.images.push(json!({
            "name": texture.name,
            "bufferView": view,
            "mimeType": "image/png",
        }));
        let index = self.images.len() - 1;
        self.image_index.insert(texture.id, index);
        Ok(index)
    }
}

/// Encodes an RGBA8 texture as PNG, favoring speed over size.
fn encode_png(texture: &Texture) -> std::io::Result<Vec<u8>> {
    use image::ImageEncoder as _;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(
            &texture.pixels,
            texture.width,
            texture.height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(std::io::Error::other)?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use glam::Vec3;
    use gw_core::mesh::MeshNode;

    use super::*;
    use crate::mesh::gltf::read_gltf;
    use crate::mesh::no_files;

    fn textured_scene() -> MeshScene {
        let texture = Arc::new(Texture::new(
            "checker",
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
            ],
        ));
        let mut base = TextureRef::new(texture.clone());
        base.sampler.wrap_u = Wrap::ClampToEdge;
        base.sampler.mag = Filter::Nearest;
        // Scale 2 × 3, turned 0.5 rad, moved by (0.25, 0.5), as the reader builds it.
        let (sin, cos) = 0.5f32.sin_cos();
        base.transform = [[cos * 2.0, -sin * 2.0], [sin * 3.0, cos * 3.0], [0.25, 0.5]];
        let mut normal = TextureRef::new(texture);
        normal.uv_set = 1;
        let material = Arc::new(Material {
            name: "painted".into(),
            base_color: [0.5, 0.25, 1.0, 0.75],
            base_color_texture: Some(base),
            metallic: 0.25,
            roughness: 0.75,
            normal_texture: Some(normal),
            normal_scale: 0.5,
            emissive: [2.0, 1.0, 0.0],
            alpha_mode: AlphaMode::Mask(0.3),
            double_sided: true,
            unlit: true,
            ..Default::default()
        });
        let mut p = Primitive::new(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            None,
            vec![0, 1, 2],
            material,
        );
        p.uvs = [
            Some(vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
            Some(vec![[0.5, 0.5]; 3]),
        ];
        p.colors = Some(vec![[1.0, 0.5, 0.25, 1.0]; 3]);
        p.tangents = Some(vec![[1.0, 0.0, 0.0, -1.0]; 3]);
        let mesh = Arc::new(Mesh::new("tri", vec![p]));

        let mut parent = MeshNode::new("parent", None, Mat4::from_translation(Vec3::Y * 2.0));
        parent.visible = false;
        let mut child = MeshNode::new("child", Some(0), Mat4::from_scale(Vec3::splat(3.0)));
        child.mesh = Some(mesh.clone());
        child.tint = Mat3::from_diagonal(Vec3::new(0.5, 1.0, 2.0));
        child.opacity = 0.5;
        // A second root, listed after the first root's child, using the same mesh.
        let mut other = MeshNode::new("other", None, Mat4::IDENTITY);
        other.mesh = Some(mesh);
        MeshScene {
            nodes: vec![parent, child, other],
        }
    }

    #[test]
    #[expect(
        clippy::cognitive_complexity,
        reason = "a test checking each part of the scene it reads back"
    )]
    fn scene_reads_back_as_written() {
        let scene = textured_scene();
        let mut bytes = Vec::new();
        write_scene_glb(&scene, &mut bytes).unwrap();
        let back = read_gltf(&bytes, &no_files).unwrap();

        assert_eq!(back.nodes.len(), 3);
        for (a, b) in scene.nodes.iter().zip(&back.nodes) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.parent, b.parent);
            assert_eq!(a.local, b.local);
            assert_eq!(a.visible, b.visible);
            assert_eq!(a.tint, b.tint);
            assert_eq!(a.opacity, b.opacity);
        }
        // The mesh is shared, as it was.
        let (m1, m2) = (
            back.nodes[1].mesh.as_ref().unwrap(),
            back.nodes[2].mesh.as_ref().unwrap(),
        );
        assert!(Arc::ptr_eq(m1, m2));

        let a = &scene.nodes[1].mesh.as_ref().unwrap().primitives[0];
        let b = &m1.primitives[0];
        assert_eq!(a.positions, b.positions);
        assert_eq!(a.normals, b.normals);
        assert_eq!(a.uvs, b.uvs);
        assert_eq!(a.colors, b.colors);
        assert_eq!(a.tangents, b.tangents);
        assert_eq!(a.indices, b.indices);

        let (ma, mb) = (&a.material, &b.material);
        assert_eq!(ma.name, mb.name);
        assert_eq!(ma.base_color, mb.base_color);
        assert_eq!((ma.metallic, ma.roughness), (mb.metallic, mb.roughness));
        assert_eq!(ma.normal_scale, mb.normal_scale);
        assert_eq!(ma.alpha_mode, mb.alpha_mode);
        assert_eq!(ma.double_sided, mb.double_sided);
        assert_eq!(ma.unlit, mb.unlit);
        for (x, y) in ma.emissive.iter().zip(mb.emissive) {
            assert!(
                (x - y).abs() < 1e-6,
                "{:?} vs {:?}",
                ma.emissive,
                mb.emissive
            );
        }
        let (ta, tb) = (
            ma.base_color_texture.as_ref().unwrap(),
            mb.base_color_texture.as_ref().unwrap(),
        );
        assert_eq!(ta.sampler, tb.sampler);
        assert_eq!(tb.texture.pixels, ta.texture.pixels);
        for (x, y) in ta
            .transform
            .as_flattened()
            .iter()
            .zip(tb.transform.as_flattened())
        {
            assert!(
                (x - y).abs() < 1e-6,
                "{:?} vs {:?}",
                ta.transform,
                tb.transform
            );
        }
        let normal = mb.normal_texture.as_ref().unwrap();
        assert_eq!(normal.uv_set, 1);
        // One image for both uses.
        assert!(Arc::ptr_eq(&normal.texture, &tb.texture));
    }
}
