//! Gaussian splats in glTF: the `KHR_gaussian_splatting` extension's
//! primitives, read ([`find`], [`read`]) and written ([`SplatPart`],
//! [`write_splats_glb`]).
//!
//! A splat primitive is a point primitive whose attributes hold each
//! splat's center (`POSITION`), rotation, linear scale, opacity (after the
//! sigmoid) and spherical harmonics, one attribute per SH coefficient, with
//! the three color channels in it. Its node's transform places it, as it
//! would a mesh.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;

use glam::Mat4;
use gw_core::mesh::MeshScene;
use gw_core::{SplatCloud, apply_filter_3d};
use serde::Deserialize;
use serde_json::json;

use super::srgb_to_linear;
use crate::IoError;

pub(super) const EXTENSION: &str = "KHR_gaussian_splatting";

/// The prefix of the extension's attribute names.
pub(super) const PREFIX: &str = "KHR_gaussian_splatting:";

/// SH coefficients per color channel in degrees 1, 2 and 3.
pub(super) const DEGREE_COEFS: [usize; 3] = [3, 5, 7];

/// A splat primitive as the file's JSON has it. gltf-json keeps only the
/// attribute names it knows (here just `POSITION` and `COLOR_0`), so
/// they're read from the JSON again.
#[derive(Debug)]
pub(super) struct SplatPrimitive {
    /// Accessor indices by attribute name.
    pub attributes: BTreeMap<String, usize>,
    mode: u32,
    kernel: Option<String>,
    color_space: Option<String>,
}

#[derive(Deserialize)]
struct RawRoot {
    #[serde(default)]
    meshes: Vec<RawMesh>,
}

#[derive(Deserialize)]
struct RawMesh {
    #[serde(default)]
    primitives: Vec<RawPrimitive>,
}

#[derive(Deserialize)]
struct RawPrimitive {
    #[serde(default)]
    attributes: BTreeMap<String, usize>,
    /// glTF's default, triangles.
    #[serde(default = "triangles")]
    mode: u32,
    #[serde(default)]
    extensions: serde_json::Map<String, serde_json::Value>,
}

fn triangles() -> u32 {
    4
}

/// glTF's `POINTS` primitive mode.
const POINTS: u32 = 0;

/// The splat primitives of the glTF whose JSON is `json`, by mesh and
/// primitive index.
pub(super) fn find(json: &[u8]) -> Result<HashMap<(usize, usize), SplatPrimitive>, IoError> {
    let root: RawRoot =
        serde_json::from_slice(json).map_err(|e| IoError::Invalid(format!("glTF: {e}")))?;
    let mut found = HashMap::new();
    for (m, mesh) in root.meshes.into_iter().enumerate() {
        for (p, primitive) in mesh.primitives.into_iter().enumerate() {
            let Some(ext) = primitive.extensions.get(EXTENSION) else {
                continue;
            };
            let text = |key: &str| ext.get(key).and_then(|v| v.as_str()).map(str::to_owned);
            let splats = SplatPrimitive {
                attributes: primitive.attributes,
                mode: primitive.mode,
                kernel: text("kernel"),
                color_space: text("colorSpace"),
            };
            found.insert((m, p), splats);
        }
    }
    Ok(found)
}

/// Reads a splat primitive's splats. A kernel other than the ellipse this
/// reads is [`IoError::Unsupported`].
pub(super) fn read(
    doc: &gltf::Document,
    buffers: &[Vec<u8>],
    primitive: &SplatPrimitive,
) -> Result<SplatCloud, IoError> {
    match primitive.kernel.as_deref() {
        Some("ellipse") => {}
        Some(kernel) => {
            return Err(IoError::Unsupported(format!(
                "glTF splats with the kernel \"{kernel}\""
            )));
        }
        None => return Err(IoError::Invalid("glTF splats without a kernel".into())),
    }
    if primitive.mode != POINTS {
        return Err(IoError::Invalid("glTF splats that aren't points".into()));
    }
    // 3DGS trains on display colors, which is what the viewport blends.
    if primitive.color_space.as_deref() == Some("lin_rec709_display") {
        log::warn!("glTF splats with linear colors: shown as if they were sRGB");
    }
    let accessor = |name: &str| {
        primitive
            .attributes
            .get(name)
            .copied()
            .ok_or_else(|| IoError::Invalid(format!("glTF splats without {name}")))
    };
    let position = accessor("POSITION")?;
    let count = doc
        .accessors()
        .nth(position)
        .ok_or_else(|| IoError::Invalid("glTF splats: no POSITION accessor".into()))?
        .count();
    let read = |name: &str, dims: usize| {
        let index = accessor(name)?;
        floats(doc, buffers, index, dims, count).map_err(|e| match e {
            IoError::Invalid(why) => IoError::Invalid(format!("glTF splats' {name}: {why}")),
            e => e,
        })
    };
    let positions = read("POSITION", 3)?;
    let rotations = read(&format!("{PREFIX}ROTATION"), 4)?;
    let scales = read(&format!("{PREFIX}SCALE"), 3)?;
    let opacities = read(&format!("{PREFIX}OPACITY"), 1)?;
    let dc = read(&format!("{PREFIX}SH_DEGREE_0_COEF_0"), 3)?;

    let name = |degree: usize, coef: usize| format!("{PREFIX}SH_DEGREE_{degree}_COEF_{coef}");
    let mut rest = Vec::new();
    for (degree, coefs) in (1..).zip(DEGREE_COEFS) {
        let present = (0..coefs)
            .filter(|&c| primitive.attributes.contains_key(&name(degree, c)))
            .count();
        if present < coefs {
            if present > 0 {
                log::warn!("glTF splats: SH degree {degree} is incomplete, so it's left out");
            }
            break;
        }
        for c in 0..coefs {
            rest.push(read(&name(degree, c), 3)?);
        }
    }

    let per_channel = rest.len();
    let mut cloud = SplatCloud::with_capacity(count, 3 * per_channel);
    for i in 0..count {
        let v3 = |v: &[f32]| [v[3 * i], v[3 * i + 1], v[3 * i + 2]];
        cloud.positions.push(v3(&positions));
        cloud
            .scales
            .push(v3(&scales).map(|s| s.max(f32::MIN_POSITIVE).ln()));
        let [x, y, z, w] = [0, 1, 2, 3].map(|k| rotations[4 * i + k]);
        cloud.rotations.push(normalize([w, x, y, z]));
        cloud.opacities.push(logit(opacities[i]));
        cloud.sh_dc.push(v3(&dc));
        // PLY order: each channel's coefficients together.
        for channel in 0..3 {
            cloud
                .sh_rest
                .extend(rest.iter().map(|coef| coef[3 * i + channel]));
        }
    }
    Ok(cloud)
}

/// A unit quaternion, or no rotation for one that can't be normalized.
fn normalize(q: [f32; 4]) -> [f32; 4] {
    let len = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    if len.is_finite() && len > 0.0 {
        q.map(|c| c / len)
    } else {
        [1.0, 0.0, 0.0, 0.0]
    }
}

/// Opacity `p` (0..1) before the sigmoid, as splats store it. Clamped, so
/// fully opaque and transparent splats stay finite.
fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

/// Accessor `index` as `count` items of `dims` floats each. Normalized
/// integers are scaled as glTF says (unsigned to 0..1, signed to -1..1),
/// others are taken as they are.
fn floats(
    doc: &gltf::Document,
    buffers: &[Vec<u8>],
    index: usize,
    dims: usize,
    count: usize,
) -> Result<Vec<f32>, IoError> {
    use gltf::accessor::DataType;
    let invalid = |why: &str| IoError::Invalid(why.to_owned());
    let accessor = doc
        .accessors()
        .nth(index)
        .ok_or_else(|| invalid("no such accessor"))?;
    if accessor.dimensions().multiplicity() != dims {
        return Err(invalid(&format!("not {dims} values a splat")));
    }
    if accessor.count() != count {
        return Err(invalid("not one a splat"));
    }
    if accessor.sparse().is_some() {
        return Err(IoError::Unsupported("sparse glTF splat attributes".into()));
    }
    let n = count * dims;
    // An accessor without a view is all zeros.
    let Some(view) = accessor.view() else {
        return Ok(vec![0.0; n]);
    };
    let ty = accessor.data_type();
    let size = ty.size();
    let item = size * dims;
    let stride = view.stride().unwrap_or(item);
    if stride < item {
        return Err(invalid("items overlap"));
    }
    let buffer = buffers
        .get(view.buffer().index())
        .ok_or_else(|| invalid("no such buffer"))?;
    let view_end = view.offset().checked_add(view.length());
    let view_bytes = view_end
        .and_then(|end| buffer.get(view.offset()..end))
        .ok_or_else(|| invalid("the buffer view is past the buffer's end"))?;
    let needed = match count {
        0 => Some(accessor.offset()),
        _ => (count - 1)
            .checked_mul(stride)
            .and_then(|s| s.checked_add(accessor.offset() + item)),
    };
    let bytes = needed
        .and_then(|end| view_bytes.get(accessor.offset()..end))
        .ok_or_else(|| invalid("past its buffer view's end"))?;
    let normalized = accessor.normalized();
    let mut out = Vec::with_capacity(n);
    for i in 0..count {
        let item = &bytes[i * stride..i * stride + item];
        for c in item.chunks_exact(size) {
            out.push(match ty {
                DataType::F32 => f32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                DataType::U32 => u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32,
                DataType::I8 => {
                    let v = f32::from(i8::from_le_bytes([c[0]]));
                    unit(v, 127.0, normalized).max(-1.0)
                }
                DataType::U8 => unit(f32::from(c[0]), 255.0, normalized),
                DataType::I16 => {
                    let v = f32::from(i16::from_le_bytes([c[0], c[1]]));
                    unit(v, 32767.0, normalized).max(-1.0)
                }
                DataType::U16 => unit(
                    f32::from(u16::from_le_bytes([c[0], c[1]])),
                    65535.0,
                    normalized,
                ),
            });
        }
    }
    Ok(out)
}

/// `v` divided by `max` if `normalized`.
fn unit(v: f32, max: f32, normalized: bool) -> f32 {
    if normalized { v / max } else { v }
}

/// glTF's component types.
const FLOAT: u32 = 5126;
const UNSIGNED_BYTE: u32 = 5121;
/// glTF's buffer view target for vertex attributes.
const ARRAY_BUFFER: u32 = 34962;

/// The SH color constant of degree 0.
const SH_C0: f32 = 0.282_094_8;

/// An attribute as written: its name, accessor type and components (each
/// one 4-byte float or, for `COLOR_0`, 4 bytes in all).
struct Written {
    name: String,
    ty: &'static str,
    width: usize,
}

/// Writes `cloud` as a GLB of one splat primitive at the origin: see
/// [`super::write_file_glb`], which writes a scene of them.
pub fn write_splats_glb(cloud: &SplatCloud, out: &mut impl Write) -> Result<(), IoError> {
    super::gltf_write::write_glb(&MeshScene::default(), &[("", Mat4::IDENTITY, cloud)], out)
}

/// A cloud to write as a splat primitive, every attribute a float, with SH
/// up to degree 3, and `COLOR_0` (the colors without view dependence,
/// linear, and opacity) for viewers without the extension, which show it
/// as points. Mip-Splatting's 3D filter is baked into the scales and
/// opacities; splats without a finite position are left out.
pub(super) struct SplatPart<'a> {
    cloud: &'a SplatCloud,
    kept: Vec<usize>,
    attributes: Vec<Written>,
}

impl<'a> SplatPart<'a> {
    /// `None` if `cloud` has no splat to write.
    pub(super) fn new(cloud: &'a SplatCloud) -> Option<Self> {
        let kept: Vec<usize> = (0..cloud.len())
            .filter(|&i| cloud.positions[i].iter().all(|p| p.is_finite()))
            .collect();
        if kept.is_empty() {
            return None;
        }
        // Coefficients a channel: the degrees the cloud has in full.
        let per_channel = [15, 8, 3, 0]
            .into_iter()
            .find(|&k| 3 * k <= cloud.sh_rest_count)
            .unwrap_or(0);
        let mut attributes = vec![
            ("POSITION".to_owned(), "VEC3", 3),
            ("COLOR_0".to_owned(), "VEC4", 1),
            (format!("{PREFIX}ROTATION"), "VEC4", 4),
            (format!("{PREFIX}SCALE"), "VEC3", 3),
            (format!("{PREFIX}OPACITY"), "SCALAR", 1),
            (format!("{PREFIX}SH_DEGREE_0_COEF_0"), "VEC3", 3),
        ];
        let mut coefs = 0;
        for (degree, count) in (1..).zip(DEGREE_COEFS) {
            if coefs + count > per_channel {
                break;
            }
            for c in 0..count {
                attributes.push((format!("{PREFIX}SH_DEGREE_{degree}_COEF_{c}"), "VEC3", 3));
            }
            coefs += count;
        }
        let attributes = attributes
            .into_iter()
            .map(|(name, ty, width)| Written { name, ty, width })
            .collect();
        Some(Self {
            cloud,
            kept,
            attributes,
        })
    }

    /// The bytes of its data, a multiple of 4.
    pub(super) fn len(&self) -> usize {
        let per_splat: usize = self.attributes.iter().map(|a| 4 * a.width).sum();
        per_splat * self.kept.len()
    }

    /// Adds its buffer views (its data starting at `offset` in the binary
    /// chunk) and accessors, and returns its primitive.
    pub(super) fn primitive(
        &self,
        mut offset: usize,
        views: &mut Vec<serde_json::Value>,
        accessors: &mut Vec<serde_json::Value>,
    ) -> serde_json::Value {
        let n = self.kept.len();
        let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for &i in &self.kept {
            for (axis, &p) in self.cloud.positions[i].iter().enumerate() {
                min[axis] = min[axis].min(p);
                max[axis] = max[axis].max(p);
            }
        }
        let mut names = serde_json::Map::new();
        for attribute in &self.attributes {
            let length = 4 * attribute.width * n;
            views.push(json!({
                "buffer": 0, "byteOffset": offset, "byteLength": length, "target": ARRAY_BUFFER,
            }));
            offset += length;
            let mut accessor = json!({
                "bufferView": views.len() - 1, "count": n, "type": attribute.ty, "componentType": FLOAT,
            });
            if attribute.name == "POSITION" {
                accessor["min"] = json!(min);
                accessor["max"] = json!(max);
            } else if attribute.name == "COLOR_0" {
                accessor["componentType"] = json!(UNSIGNED_BYTE);
                accessor["normalized"] = json!(true);
            }
            accessors.push(accessor);
            names.insert(attribute.name.clone(), json!(accessors.len() - 1));
        }
        json!({
            "attributes": names,
            "mode": POINTS,
            "extensions": {EXTENSION: {"kernel": "ellipse", "colorSpace": "srgb_rec709_display"}},
        })
    }

    /// Writes its data, [`Self::len`] bytes, in the order of its views: an
    /// attribute at a time, so a big cloud isn't copied whole.
    pub(super) fn write_data(&self, out: &mut impl Write) -> std::io::Result<()> {
        let (cloud, n) = (self.cloud, self.kept.len());
        let own = cloud.sh_rest_count / 3;
        let mut bytes = Vec::new();
        for (index, attribute) in self.attributes.iter().enumerate() {
            bytes.clear();
            bytes.reserve(4 * attribute.width * n);
            // `bytes` is an argument rather than captured: a closure that
            // borrowed it mutably would keep the match arms below from using it.
            let put = |bytes: &mut Vec<u8>, values: &[f32]| {
                values.iter().for_each(|v| bytes.extend(v.to_le_bytes()));
            };
            for &i in &self.kept {
                match index {
                    0 => put(&mut bytes, &cloud.positions[i]),
                    1 => {
                        let rgb = cloud.sh_dc[i]
                            .map(|c| srgb_to_linear((c * SH_C0 + 0.5).clamp(0.0, 1.0)));
                        let [r, g, b] = rgb.map(unorm8);
                        let alpha = unorm8(baked(cloud, i).1);
                        bytes.extend([r, g, b, alpha]);
                    }
                    2 => {
                        let [w, x, y, z] = normalize(cloud.rotations[i]);
                        put(&mut bytes, &[x, y, z, w]);
                    }
                    3 => put(&mut bytes, &baked(cloud, i).0),
                    4 => put(&mut bytes, &[baked(cloud, i).1]),
                    5 => put(&mut bytes, &cloud.sh_dc[i]),
                    _ => {
                        let k = index - 6;
                        let rest = &cloud.sh_rest[i * cloud.sh_rest_count..];
                        put(&mut bytes, &[rest[k], rest[own + k], rest[2 * own + k]]);
                    }
                }
            }
            out.write_all(&bytes)?;
        }
        Ok(())
    }
}

/// Splat `i`'s linear scales and opacity, its Mip-Splatting filter baked in.
fn baked(cloud: &SplatCloud, i: usize) -> ([f32; 3], f32) {
    let alpha = 1.0 / (1.0 + (-cloud.opacities[i]).exp());
    let filter = cloud.filter_3d.as_ref().map_or(0.0, |f| f[i]);
    let (scale, dim) = apply_filter_3d(cloud.scales[i], filter);
    (scale.to_array(), alpha * dim)
}

/// `v` (0..1) as a normalized byte.
fn unorm8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use glam::{Mat4, Vec3};

    use crate::IoError;
    use crate::mesh::gltf::{read_gltf, read_gltf_file};
    use crate::mesh::no_files;

    /// An accessor's data: its JSON (`componentType`, `type` and the
    /// like, without `bufferView` or `count`) and bytes, `stride`
    /// apart if given.
    struct Data {
        json: String,
        bytes: Vec<u8>,
        stride: Option<usize>,
    }

    fn floats(ty: &str, values: &[f32]) -> Data {
        Data {
            json: format!(r#""componentType": 5126, "type": "{ty}""#),
            bytes: values.iter().flat_map(|v| v.to_le_bytes()).collect(),
            stride: None,
        }
    }

    /// A GLB with `count` splats in mesh 0 (attributes by name, a splat
    /// primitive of `extension`'s JSON), more meshes from `meshes` (JSON,
    /// each starting with a comma) using accessors after the splats', and
    /// `nodes` (JSON) using them.
    fn glb(count: usize, attributes: Vec<(String, Data)>, extension: &str, nodes: &str) -> Vec<u8> {
        glb_with(count, attributes, extension, nodes, "", Vec::new())
    }

    fn glb_with(
        count: usize,
        attributes: Vec<(String, Data)>,
        extension: &str,
        nodes: &str,
        meshes: &str,
        more: Vec<(Data, usize)>,
    ) -> Vec<u8> {
        let mut bin = Vec::new();
        let (mut views, mut accessors, mut names) = (Vec::new(), Vec::new(), Vec::new());
        let mut add = |data: &Data, count: usize, extra: &str| {
            let stride = data
                .stride
                .map_or(String::new(), |s| format!(r#", "byteStride": {s}"#));
            views.push(format!(
                r#"{{"buffer": 0, "byteOffset": {}, "byteLength": {}{stride}}}"#,
                bin.len(),
                data.bytes.len()
            ));
            bin.extend(&data.bytes);
            while bin.len() % 4 != 0 {
                bin.push(0);
            }
            let view = views.len() - 1;
            accessors.push(format!(
                r#"{{"bufferView": {view}, "count": {count}, {}{extra}}}"#,
                data.json
            ));
            accessors.len() - 1
        };
        for (name, data) in &attributes {
            let bounds = if name == "POSITION" {
                r#", "min": [-100, -100, -100], "max": [100, 100, 100]"#
            } else {
                ""
            };
            let index = add(data, count, bounds);
            names.push(format!(r#""{name}": {index}"#));
        }
        for (data, count) in &more {
            add(data, *count, "");
        }
        let json = format!(
            r#"{{
            "asset": {{"version": "2.0"}},
            "extensionsUsed": ["KHR_gaussian_splatting"],
            "scene": 0,
            "scenes": [{{"nodes": [0]}}],
            "nodes": {nodes},
            "meshes": [{{"name": "splat mesh", "primitives": [{{"attributes": {{{}}}, "mode": 0,
                "extensions": {{"KHR_gaussian_splatting": {extension}}}}}]}}{meshes}],
            "accessors": [{}],
            "bufferViews": [{}],
            "buffers": [{{"byteLength": {}}}]
        }}"#,
            names.join(", "),
            accessors.join(", "),
            views.join(", "),
            bin.len()
        );
        let mut json = json.into_bytes();
        while json.len() % 4 != 0 {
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

    const ELLIPSE: &str = r#"{"kernel": "ellipse", "colorSpace": "srgb_rec709_display"}"#;

    /// Two splats with SH degree 1, every attribute a float.
    fn two_splats() -> Vec<(String, Data)> {
        let k = |name: &str| format!("KHR_gaussian_splatting:{name}");
        vec![
            (
                "POSITION".into(),
                floats("VEC3", &[1.0, 2.0, 3.0, -1.0, 0.0, 0.5]),
            ),
            // x, y, z, w: a quarter turn about Z, and none (unnormalized).
            (
                k("ROTATION"),
                floats(
                    "VEC4",
                    &[0.0, 0.0, 0.5f32.sqrt(), 0.5f32.sqrt(), 0.0, 0.0, 0.0, 2.0],
                ),
            ),
            (k("SCALE"), floats("VEC3", &[1.0, 0.5, 2.0, 0.1, 0.1, 0.1])),
            (k("OPACITY"), floats("SCALAR", &[0.5, 1.0])),
            (
                k("SH_DEGREE_0_COEF_0"),
                floats("VEC3", &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]),
            ),
            // Coefficient c of splat i, channel ch: i + c / 10 + ch / 100.
            (
                k("SH_DEGREE_1_COEF_0"),
                floats("VEC3", &[0.0, 0.01, 0.02, 1.0, 1.01, 1.02]),
            ),
            (
                k("SH_DEGREE_1_COEF_1"),
                floats("VEC3", &[0.1, 0.11, 0.12, 1.1, 1.11, 1.12]),
            ),
            (
                k("SH_DEGREE_1_COEF_2"),
                floats("VEC3", &[0.2, 0.21, 0.22, 1.2, 1.21, 1.22]),
            ),
        ]
    }

    /// A cloud of `n` splats with `rest` SH floats each, every value
    /// different.
    fn varied(n: usize, rest: usize) -> gw_core::SplatCloud {
        let mut cloud = gw_core::SplatCloud::with_capacity(n, rest);
        for i in 0..n {
            let f = i as f32;
            cloud.positions.push([f, -f * 0.5, 2.0]);
            cloud.scales.push([-1.0 - f * 0.1, -2.0, -0.5]);
            let q = glam::Quat::from_rotation_y(f * 0.3) * glam::Quat::from_rotation_x(0.2);
            cloud.rotations.push([q.w, q.x, q.y, q.z]);
            cloud.opacities.push(f - 1.0);
            cloud.sh_dc.push([0.1 * f, -0.2, 0.3]);
            cloud
                .sh_rest
                .extend((0..rest).map(|k| (k as f32 - f) * 0.01));
        }
        cloud
    }

    #[test]
    fn written_splats_read_back_for_every_sh_degree() {
        for rest in [0, 9, 24, 45] {
            let cloud = varied(5, rest);
            let mut glb = Vec::new();
            super::write_splats_glb(&cloud, &mut glb).unwrap();
            let file = read_gltf_file(&glb, &no_files).unwrap();
            let back = &file.splats[0].cloud;
            assert_eq!(file.splats[0].transform, Mat4::IDENTITY);
            assert_eq!(back.positions, cloud.positions);
            assert_eq!(back.sh_dc, cloud.sh_dc);
            assert_eq!(back.sh_rest_count, rest);
            assert_eq!(back.sh_rest, cloud.sh_rest, "SH, {rest} a splat");
            for i in 0..5 {
                for k in 0..3 {
                    assert!((back.scales[i][k] - cloud.scales[i][k]).abs() < 1e-5);
                }
                for k in 0..4 {
                    assert!((back.rotations[i][k] - cloud.rotations[i][k]).abs() < 1e-6);
                }
                assert!((back.opacities[i] - cloud.opacities[i]).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn a_scene_of_meshes_and_splats_reads_back_as_written() {
        use std::sync::Arc;

        use gw_core::mesh::{Material, Mesh, MeshFile, MeshScene, PlacedSplats, Primitive};

        let corners = vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let triangle = Primitive::new(corners, None, vec![0, 1, 2], Arc::new(Material::default()));
        let moved = Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 2.0, 3.0),
            glam::Quat::from_rotation_y(0.5),
            Vec3::X,
        );
        let placed = |name: &str, transform, cloud| PlacedSplats {
            name: name.into(),
            transform,
            cloud,
        };
        let file = MeshFile {
            scene: MeshScene::single(Mesh::new("tri", vec![triangle])),
            splats: vec![
                placed("statue", moved, varied(5, 9)),
                placed("nothing", Mat4::IDENTITY, varied(0, 0)),
                placed("", Mat4::IDENTITY, varied(3, 0)),
            ],
        };
        let mut glb = Vec::new();
        crate::mesh::write_file_glb(&file, &mut glb).unwrap();
        let back = read_gltf_file(&glb, &no_files).unwrap();

        assert_eq!(back.scene.stats().triangles, 1);
        // The empty cloud is left out.
        assert_eq!(back.splats.len(), 2);
        let statue = &back.splats[0];
        assert_eq!(statue.name, "statue");
        assert!(statue.transform.abs_diff_eq(moved, 1e-6));
        assert_eq!(statue.cloud.positions, file.splats[0].cloud.positions);
        assert_eq!(statue.cloud.sh_rest, file.splats[0].cloud.sh_rest);
        assert_eq!(back.splats[1].name, "");
        assert_eq!(
            back.splats[1].cloud.positions,
            file.splats[2].cloud.positions
        );
    }

    #[test]
    fn the_filter_is_baked_in_and_lost_splats_left_out() {
        let mut cloud = varied(3, 0);
        cloud.filter_3d = Some(vec![0.0, 0.5, 0.0]);
        cloud.positions[2] = [f32::NAN, 0.0, 0.0];
        let mut glb = Vec::new();
        super::write_splats_glb(&cloud, &mut glb).unwrap();
        let back = &read_gltf_file(&glb, &no_files).unwrap().splats[0].cloud;
        assert_eq!(back.len(), 2);
        assert!(back.filter_3d.is_none());
        let (scale, dim) = gw_core::apply_filter_3d(cloud.scales[1], 0.5);
        assert!((back.scales[1][0] - scale.x.ln()).abs() < 1e-5);
        let alpha = |x: f32| 1.0 / (1.0 + (-x).exp());
        assert!((alpha(back.opacities[1]) - alpha(cloud.opacities[1]) * dim).abs() < 1e-5);

        // No splats: a glTF of nothing.
        let mut empty = Vec::new();
        super::write_splats_glb(&varied(0, 0), &mut empty).unwrap();
        let error = read_gltf_file(&empty, &no_files).unwrap_err();
        assert!(
            error.to_string().contains("no triangle meshes or splats"),
            "{error}"
        );
    }

    #[test]
    fn splats_are_read_as_ply_stores_them_where_their_node_is() {
        let nodes = r#"[{"name": "parent", "translation": [0, 5, 0], "children": [1]},
                        {"name": "porch", "mesh": 0, "scale": [2, 2, 2]}]"#;
        let file = read_gltf_file(&glb(2, two_splats(), ELLIPSE, nodes), &no_files).unwrap();
        assert_eq!(file.scene.stats().meshes, 0);
        let [placed] = &file.splats[..] else {
            panic!("{} splat parts", file.splats.len());
        };
        assert_eq!(placed.name, "porch");
        let expected = Mat4::from_translation(Vec3::Y * 5.0) * Mat4::from_scale(Vec3::splat(2.0));
        assert!(placed.transform.abs_diff_eq(expected, 1e-6));
        let c = &placed.cloud;
        assert_eq!(c.positions, [[1.0, 2.0, 3.0], [-1.0, 0.0, 0.5]]);
        let h = 0.5f32.sqrt();
        let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
        assert!(
            close(c.rotations[0], [h, 0.0, 0.0, h]),
            "{:?}",
            c.rotations[0]
        );
        assert_eq!(c.rotations[1], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(c.scales[0], [0.0, 0.5f32.ln(), 2.0f32.ln()]);
        assert_eq!(c.opacities[0], 0.0);
        assert!(c.opacities[1] > 13.0 && c.opacities[1].is_finite());
        assert_eq!(c.sh_dc[1], [0.4, 0.5, 0.6]);
        assert_eq!(c.sh_rest_count, 9);
        // PLY order: the red coefficients, then green, then blue.
        assert_eq!(
            &c.sh_rest[..9],
            [0.0, 0.1, 0.2, 0.01, 0.11, 0.21, 0.02, 0.12, 0.22]
        );
        assert_eq!(c.sh_rest[9 + 3], 1.01);
        assert!(read_gltf(&glb(2, two_splats(), ELLIPSE, nodes), &no_files).is_err());
    }

    #[test]
    fn quantized_attributes_are_scaled_and_strided() {
        let mut attributes = two_splats();
        attributes.truncate(5);
        // Rotations as snorm16, 4 bytes of padding after each.
        let mut bytes = Vec::new();
        for q in [[0i16, 0, 0, 32767], [0, -32767, 0, 0]] {
            bytes.extend(q.iter().flat_map(|v| v.to_le_bytes()));
            bytes.extend([0; 4]);
        }
        attributes[1].1 = Data {
            json: r#""componentType": 5122, "type": "VEC4", "normalized": true"#.into(),
            bytes,
            stride: Some(12),
        };
        attributes[3].1 = Data {
            json: r#""componentType": 5121, "type": "SCALAR", "normalized": true"#.into(),
            bytes: vec![255, 51],
            stride: None,
        };
        let nodes = r#"[{"mesh": 0}]"#;
        let file = read_gltf_file(&glb(2, attributes, ELLIPSE, nodes), &no_files).unwrap();
        let c = &file.splats[0].cloud;
        assert_eq!(file.splats[0].name, "splat mesh", "named after the mesh");
        assert_eq!(c.rotations, [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, -1.0, 0.0]]);
        let opacity = 1.0 / (1.0 + (-c.opacities[1]).exp());
        assert!((opacity - 0.2).abs() < 1e-6, "{opacity}");
        assert_eq!(c.sh_rest_count, 0);
    }

    #[test]
    fn meshes_and_splats_come_together_and_shared_splats_twice() {
        let nodes = r#"[{"children": [1, 2, 3]}, {"name": "a", "mesh": 0},
                        {"name": "b", "mesh": 0, "translation": [1, 0, 0]}, {"name": "tri", "mesh": 1}]"#;
        let triangle = r#", {"primitives": [{"attributes": {"POSITION": 8}}]}"#;
        let corners = floats("VEC3", &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let corners = Data {
            json: format!(r#"{}, "min": [0, 0, 0], "max": [1, 1, 0]"#, corners.json),
            ..corners
        };
        let data = glb_with(
            2,
            two_splats(),
            ELLIPSE,
            nodes,
            triangle,
            vec![(corners, 3)],
        );
        let file = read_gltf_file(&data, &no_files).unwrap();
        assert_eq!(file.scene.stats().triangles, 1);
        let names: Vec<&str> = file.splats.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(file.splats[0].cloud, file.splats[1].cloud);
        assert_eq!(file.splats[1].transform.w_axis.x, 1.0);
        // Meshes alone, for what reads only those.
        assert_eq!(read_gltf(&data, &no_files).unwrap().stats().triangles, 1);
    }

    #[test]
    fn incomplete_sh_degrees_are_left_out() {
        let mut attributes = two_splats();
        let coef = floats("VEC3", &[9.0; 6]);
        attributes.push(("KHR_gaussian_splatting:SH_DEGREE_2_COEF_0".into(), coef));
        let file = read_gltf_file(&glb(2, attributes, ELLIPSE, r#"[{"mesh": 0}]"#), &no_files);
        assert_eq!(file.unwrap().splats[0].cloud.sh_rest_count, 9);
    }

    #[test]
    fn other_kernels_are_left_out_and_bad_splats_refused() {
        let nodes = r#"[{"mesh": 0}]"#;
        let other = r#"{"kernel": "future", "colorSpace": "srgb_rec709_display"}"#;
        let error = read_gltf_file(&glb(2, two_splats(), other, nodes), &no_files).unwrap_err();
        assert!(
            error.to_string().contains("no triangle meshes or splats"),
            "{error}"
        );

        let mut missing = two_splats();
        missing.remove(3);
        let error = read_gltf_file(&glb(2, missing, ELLIPSE, nodes), &no_files).unwrap_err();
        assert!(error.to_string().contains("OPACITY"), "{error}");

        let mut short = two_splats();
        short[2].1.bytes.truncate(12);
        let error = read_gltf_file(&glb(2, short, ELLIPSE, nodes), &no_files).unwrap_err();
        assert!(matches!(error, IoError::Invalid(_)), "{error}");

        let required = glb(2, two_splats(), ELLIPSE, nodes);
        let json = String::from_utf8_lossy(&required).replace(
            r#""extensionsUsed""#,
            r#""extensionsRequired": ["KHR_gaussian_splatting_compression_spz_2"], "extensionsUsed""#,
        );
        // Its JSON alone, read as `.gltf` text: refused for the extension.
        let start = json.find('{').unwrap();
        let end = json.rfind('}').unwrap();
        let error = read_gltf_file(&json.as_bytes()[start..=end], &no_files).unwrap_err();
        assert!(error.to_string().contains("compression_spz_2"), "{error}");
    }
}
