//! Wavefront OBJ meshes with MTL materials (parsed by `tobj`).
//!
//! MTL describes Phong-style materials; they're mapped onto PBR: `Kd` and
//! `map_Kd` become the base color, shininess `Ns` a roughness, and the PBR
//! extension keys (`Pr`, `Pm`, `map_Pr`, `map_Pm`, `norm`) are used if present.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::BufReader;
use std::sync::Arc;

use glam::Mat4;
use gw_core::color::srgb_to_linear;
use gw_core::mesh::{
    AlphaMode, Material, Mesh, MeshFile, MeshNode, MeshScene, Primitive, TextureRef,
};

use super::{Resolver, read_texture};
use crate::IoError;

/// `mtl` with its colors written out in full. MTL lets a color give red
/// alone (`Kd 0.8`: green and blue the same), which tobj 4.0.5 panics on
/// (as on two values, or none). The text is otherwise kept as it is: not
/// all of it need be UTF-8.
fn full_colors(mtl: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(mtl.len() + 64);
    for line in mtl.split(|&b| b == b'\n') {
        let mut words = line
            .split(u8::is_ascii_whitespace)
            .filter(|w| !w.is_empty());
        let key = words.next().unwrap_or_default();
        if [&b"Ka"[..], b"Kd", b"Ks", b"Ke"].contains(&key) {
            let values: Vec<&[u8]> = words.collect();
            match values.len() {
                // No color: tobj would only fail on it.
                0 => continue,
                1 | 2 => {
                    out.extend_from_slice(key);
                    for i in 0..3 {
                        out.push(b' ');
                        out.extend_from_slice(values[i.min(values.len() - 1)]);
                    }
                    out.push(b'\n');
                    continue;
                }
                _ => {}
            }
        }
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    out
}

pub fn read_obj(data: &[u8], resolve: Resolver) -> Result<MeshFile, IoError> {
    // In a cell, as tobj takes the loader of the materials as a `Fn`.
    let left_out = RefCell::new(Vec::new());
    let options = tobj::LoadOptions {
        triangulate: true,
        single_index: true,
        ignore_points: true,
        ignore_lines: true,
    };
    let (models, materials) = tobj::load_obj_buf(&mut BufReader::new(data), &options, |path| {
        let name = path.to_string_lossy();
        let Some(bytes) = resolve(&name) else {
            let missing = format!("material library {name} not found");
            left_out.borrow_mut().push(missing);
            return Err(tobj::LoadError::OpenFileFailed);
        };
        tobj::load_mtl_buf(&mut BufReader::new(full_colors(&bytes).as_slice())).inspect_err(|e| {
            let broken = format!("material library {name}: {e}");
            left_out.borrow_mut().push(broken);
        })
    })
    .map_err(|e| IoError::Invalid(format!("OBJ: {e}")))?;
    // A missing material library isn't fatal: the meshes still show.
    let materials = materials.unwrap_or_default();

    let mut textures = TextureCache::new(resolve, left_out.into_inner());
    let materials: Vec<Arc<Material>> = materials
        .iter()
        .map(|m| Arc::new(convert_material(m, &mut textures)))
        .collect();
    let default_material = Arc::new(Material {
        roughness: 0.8,
        double_sided: true,
        ..Default::default()
    });

    let mut scene = MeshScene::default();
    for model in models {
        let m = model.mesh;
        if m.indices.is_empty() {
            continue;
        }
        let positions: Vec<[f32; 3]> = m.positions.as_chunks::<3>().0.to_vec();
        let n = positions.len();
        let normals = (m.normals.len() == n * 3).then(|| m.normals.as_chunks::<3>().0.to_vec());
        let material = m
            .material_id
            .and_then(|i| materials.get(i))
            .unwrap_or(&default_material)
            .clone();
        let mut primitive = Primitive::new(positions, normals, m.indices, material);
        if m.texcoords.len() == n * 2 {
            // OBJ's v axis points up; images (and glTF's v) go down.
            let uvs = m.texcoords.as_chunks::<2>().0;
            primitive.uvs[0] = Some(uvs.iter().map(|&[u, v]| [u, 1.0 - v]).collect());
        }
        if m.vertex_color.len() == n * 3 {
            let colors = m.vertex_color.as_chunks::<3>().0;
            primitive.colors = Some(
                colors
                    .iter()
                    .map(|c| {
                        let [r, g, b] = c.map(srgb_to_linear);
                        [r, g, b, 1.0]
                    })
                    .collect(),
            );
        }
        let mut node = MeshNode::new(model.name.clone(), None, Mat4::IDENTITY);
        node.mesh = Some(Arc::new(Mesh::new(model.name, vec![primitive])));
        scene.nodes.push(node);
    }
    if scene.nodes.is_empty() {
        return Err(IoError::Invalid("OBJ has no faces".into()));
    }
    Ok(MeshFile {
        left_out: textures.left_out,
        ..MeshFile::new(scene)
    })
}

fn convert_material(m: &tobj::Material, textures: &mut TextureCache<'_>) -> Material {
    let param = |key: &str| m.unknown_param.get(key).map(String::as_str);
    let number = |key: &str| param(key).and_then(|v| v.trim().parse::<f32>().ok());
    let [r, g, b] = m.diffuse.unwrap_or([0.8; 3]);
    let alpha = m.dissolve.unwrap_or(1.0).clamp(0.0, 1.0);
    // Blinn-Phong exponent to GGX roughness (a common approximation).
    let shininess_roughness = m
        .shininess
        .map(|ns| (2.0 / (ns.max(0.0) + 2.0)).sqrt())
        .unwrap_or(0.8);
    let mut material = Material {
        name: m.name.clone(),
        base_color: [r, g, b, alpha],
        metallic: number("Pm").unwrap_or(0.0).clamp(0.0, 1.0),
        roughness: number("Pr").unwrap_or(shininess_roughness).clamp(0.0, 1.0),
        emissive: m.emissive.unwrap_or([0.0; 3]),
        alpha_mode: if alpha < 1.0 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        },
        ..Default::default()
    };
    material.base_color_texture = m.diffuse_texture.as_deref().and_then(|t| textures.get(t));
    material.emissive_texture = param("map_Ke").and_then(|t| textures.get(t));
    if material.emissive_texture.is_some() && material.emissive == [0.0; 3] {
        material.emissive = [1.0; 3];
    }
    // `map_Bump`/`bump` is a height map in classic MTL, but exporters
    // (Blender among them) write normal maps there too. Height maps aren't
    // supported, so only use it if it looks like a normal map.
    let normal = param("norm").and_then(|t| textures.get(t)).or_else(|| {
        let t = textures.get(m.normal_texture.as_deref()?)?;
        looks_like_normal_map(&t.texture.pixels).then_some(t)
    });
    material.normal_texture = normal;
    let rough = param("map_Pr").and_then(|t| textures.get(t));
    let metal = param("map_Pm").and_then(|t| textures.get(t));
    if let Some(combined) = metallic_roughness(rough.as_ref(), metal.as_ref()) {
        // The maps hold the values; the factors multiply them.
        if rough.is_some() {
            material.roughness = 1.0;
        }
        if metal.is_some() {
            material.metallic = 1.0;
        }
        material.metallic_roughness_texture = Some(combined);
    }
    material
}

/// Grayscale roughness and metalness maps combined the glTF way: roughness
/// in G, metalness in B. A missing one (or one of another size) reads 1, so
/// its factor alone decides.
fn metallic_roughness(
    rough: Option<&TextureRef>,
    metal: Option<&TextureRef>,
) -> Option<TextureRef> {
    let first = rough.or(metal)?;
    let (w, h) = (first.texture.width, first.texture.height);
    let fits = |t: &&TextureRef| t.texture.width == w && t.texture.height == h;
    let (rough, metal) = (rough.filter(fits), metal.filter(fits));
    let mut pixels = vec![255u8; (w * h * 4) as usize];
    for (channel, map) in [(1, rough), (2, metal)] {
        let Some(map) = map else { continue };
        for (dst, src) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(map.texture.pixels.as_chunks::<4>().0)
        {
            dst[channel] = src[0];
        }
    }
    let name = format!("{} (metallic-roughness)", first.texture.name);
    let texture = gw_core::mesh::Texture::new(name, w, h, pixels);
    Some(TextureRef {
        texture: Arc::new(texture),
        ..first.clone()
    })
}

/// A normal map's average color is close to (0.5, 0.5, 1): mostly facing out.
fn looks_like_normal_map(rgba: &[u8]) -> bool {
    let (pixels, _) = rgba.as_chunks::<4>();
    let step = (pixels.len() / 4096).max(1);
    let mut sum = [0u64; 3];
    let mut n = 0u64;
    for p in pixels.iter().step_by(step) {
        for c in 0..3 {
            sum[c] += u64::from(p[c]);
        }
        n += 1;
    }
    let mean = sum.map(|s| s as f32 / n.max(1) as f32 / 255.0);
    mean[2] > 0.7 && (mean[0] - 0.5).abs() < 0.15 && (mean[1] - 0.5).abs() < 0.15
}

/// Loads each texture file once, however many materials use it.
struct TextureCache<'a> {
    resolve: Resolver<'a>,
    loaded: HashMap<String, Option<TextureRef>>,
    /// [`MeshFile::left_out`]
    left_out: Vec<String>,
}

impl<'a> TextureCache<'a> {
    fn new(resolve: Resolver<'a>, left_out: Vec<String>) -> Self {
        Self {
            resolve,
            loaded: HashMap::new(),
            left_out,
        }
    }

    /// `spec` is an MTL texture statement's argument: options such as
    /// `-bm 1.0` followed by the file name.
    fn get(&mut self, spec: &str) -> Option<TextureRef> {
        let path = texture_path(spec);
        if let Some(t) = self.loaded.get(&path) {
            return t.clone();
        }
        let bytes = (self.resolve)(&path);
        let texture = read_texture(&path, bytes, &mut self.left_out).map(TextureRef::new);
        self.loaded.insert(path, texture.clone());
        texture
    }
}

/// The file name in an MTL texture statement, skipping options like
/// `-s 1 1 1` or `-clamp on` before it. File names may contain spaces.
fn texture_path(spec: &str) -> String {
    let mut words = spec.split_whitespace().peekable();
    while let Some(word) = words.peek() {
        if !word.starts_with('-') || word.parse::<f32>().is_ok() {
            break;
        }
        words.next();
        // An option's arguments: numbers, or on/off.
        while let Some(arg) = words.peek() {
            if arg.parse::<f32>().is_ok() || matches!(*arg, "on" | "off") {
                words.next();
            } else {
                break;
            }
        }
    }
    words.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::tests::png;

    const CUBE_FACE: &str = "mtllib m.mtl
o Quad
v 0 0 0
v 1 0 0
v 1 1 0
v 0 1 0
vt 0 0
vt 1 0
vt 1 1
vt 0 1
vn 0 0 1
usemtl red
f 1/1/1 2/2/1 3/3/1 4/4/1
";

    #[test]
    fn reads_quad_with_material_and_texture() {
        let resolve = |name: &str| match name {
            "m.mtl" => Some(b"newmtl red\nKd 1 0 0\nNs 98\nmap_Kd -s 1 1 1 tex/red.png\n".to_vec()),
            "tex/red.png" => Some(png(2, 2, [255, 0, 0, 255])),
            _ => None,
        };
        let file = read_obj(CUBE_FACE.as_bytes(), &resolve).unwrap();
        assert!(file.left_out.is_empty(), "{:?}", file.left_out);
        let scene = file.scene;
        assert_eq!(scene.nodes.len(), 1);
        let mesh = scene.nodes[0].mesh.as_ref().unwrap();
        let p = &mesh.primitives[0];
        assert_eq!(p.triangle_count(), 2);
        assert_eq!(p.normals[0], [0.0, 0.0, 1.0]);
        // v is flipped to point down the image.
        assert_eq!(p.uvs[0].as_ref().unwrap()[0], [0.0, 1.0]);
        let m = &p.material;
        assert_eq!(m.base_color, [1.0, 0.0, 0.0, 1.0]);
        assert!((m.roughness - 0.1414).abs() < 1e-3);
        assert_eq!(m.base_color_texture.as_ref().unwrap().texture.width, 2);
    }

    /// A color of red alone is a gray (MTL: green and blue are the same).
    #[test]
    fn a_color_of_one_value_is_a_gray() {
        let resolve = |name: &str| (name == "m.mtl").then(|| b"newmtl red\nKd 0.5\nKs\n".to_vec());
        let scene = read_obj(CUBE_FACE.as_bytes(), &resolve).unwrap().scene;
        let p = &scene.nodes[0].mesh.as_ref().unwrap().primitives[0];
        let [r, g, b, _] = p.material.base_color;
        assert!(r > 0.0 && r == g && g == b, "{:?}", p.material.base_color);
    }

    #[test]
    fn missing_material_library_still_loads() {
        let file = read_obj(CUBE_FACE.as_bytes(), &crate::mesh::no_files).unwrap();
        let p = &file.scene.nodes[0].mesh.as_ref().unwrap().primitives[0];
        assert_eq!(p.material.base_color, [1.0; 4]);
        assert_eq!(file.left_out, ["material library m.mtl not found"]);
    }

    /// Named once, however many materials use it.
    #[test]
    fn textures_that_dont_read_are_named() {
        let mtl = "newmtl red\nmap_Kd a.png\nmap_Ke b.png\nnewmtl blue\nmap_Kd a.png\n";
        let resolve = |name: &str| match name {
            "m.mtl" => Some(mtl.as_bytes().to_vec()),
            "b.png" => Some(b"not a picture".to_vec()),
            _ => None,
        };
        let file = read_obj(CUBE_FACE.as_bytes(), &resolve).unwrap();
        let [missing, broken] = &file.left_out[..] else {
            panic!("{:?}", file.left_out);
        };
        assert_eq!(missing, "texture a.png not found");
        assert!(broken.starts_with("texture b.png: "), "{broken}");
    }

    #[test]
    fn texture_options_are_skipped() {
        assert_eq!(texture_path("-bm 0.5 my normal.png"), "my normal.png");
        assert_eq!(texture_path("-clamp on -o 1 2 3 a.jpg"), "a.jpg");
        assert_eq!(texture_path("plain.png"), "plain.png");
    }
}
