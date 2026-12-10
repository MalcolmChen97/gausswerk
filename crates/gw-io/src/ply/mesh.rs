//! PLY meshes: vertices with their normals, colors and texture coordinates,
//! and faces, fan-triangulated.

use super::{Element, Format, Header, PlyError, Property, ScalarType, parse_header};

/// Whether `data` is a PLY with faces.
pub fn is_mesh_ply(data: &[u8]) -> bool {
    parse_header(data).is_ok_and(|h| h.elements.iter().any(|e| e.name == "face" && e.count > 0))
}

/// The body of a PLY file, read one value at a time.
enum Body<'a> {
    Ascii(std::str::SplitAsciiWhitespace<'a>),
    Binary {
        data: &'a [u8],
        pos: usize,
        big_endian: bool,
    },
}

impl<'a> Body<'a> {
    fn new(data: &'a [u8], header: &Header) -> Result<Self, PlyError> {
        let body = &data[header.body_offset..];
        Ok(match header.format {
            Format::Ascii => Self::Ascii(
                std::str::from_utf8(body)
                    .map_err(|_| PlyError::BadHeader("ASCII body is not valid UTF-8".into()))?
                    .split_ascii_whitespace(),
            ),
            format => Self::Binary {
                data: body,
                pos: 0,
                big_endian: format == Format::BinaryBigEndian,
            },
        })
    }

    fn next(&mut self, ty: ScalarType) -> Result<f64, PlyError> {
        match self {
            Self::Ascii(tokens) => {
                let tok = tokens.next().ok_or(PlyError::UnexpectedEof)?;
                tok.parse()
                    .map_err(|_| PlyError::BadAsciiValue(tok.to_owned()))
            }
            Self::Binary {
                data,
                pos,
                big_endian,
            } => {
                let bytes = data
                    .get(*pos..*pos + ty.size())
                    .ok_or(PlyError::UnexpectedEof)?;
                *pos += ty.size();
                Ok(ty.read_f64(bytes, *big_endian))
            }
        }
    }
}

/// Reads a PLY mesh: vertices with optional normals, colors and texture
/// coordinates (per vertex, or per face corner as MeshLab writes them), and
/// polygon faces. A texture named in a `comment TextureFile` line is loaded
/// through `resolve`.
pub fn read_mesh_ply(
    data: &[u8],
    resolve: crate::mesh::Resolver,
) -> Result<gw_core::mesh::MeshScene, crate::IoError> {
    use std::sync::Arc;

    use gw_core::mesh::{Material, Mesh, MeshScene, Primitive, TextureRef};

    let header = parse_header(data)?;
    let mut body = Body::new(data, &header)?;

    let mut columns: [Vec<f32>; 12] = Default::default();
    // Scale that maps each color column to 0–1, by its type.
    let mut color_scale = [1.0f32; 12];
    let mut indices: Vec<u32> = Vec::new();
    // Per face corner, in the order of `indices`.
    let mut corner_uvs: Vec<[f32; 2]> = Vec::new();
    for element in &header.elements {
        match element.name.as_str() {
            "vertex" => read_vertices(&mut body, element, &mut columns, &mut color_scale)?,
            "face" => read_faces(&mut body, element, &mut indices, &mut corner_uvs)?,
            _ => skip_element_values(&mut body, element)?,
        }
    }

    let [x, y, z, nx, ny, nz, r, g, b, a, u, v] = &columns;
    let n = x.len();
    if n == 0 || y.len() != n || z.len() != n {
        return Err(PlyError::MissingProperty("x").into());
    }
    if indices.is_empty() {
        return Err(crate::IoError::Unsupported(
            "PLY point clouds without faces (that aren't Gaussian splats)".into(),
        ));
    }
    let full = |c: &Vec<f32>| c.len() == n;
    let mut positions: Vec<[f32; 3]> = (0..n).map(|i| [x[i], y[i], z[i]]).collect();
    let mut normals: Option<Vec<[f32; 3]>> =
        (full(nx) && full(ny) && full(nz)).then(|| (0..n).map(|i| [nx[i], ny[i], nz[i]]).collect());
    let mut colors: Option<Vec<[f32; 4]>> = (full(r) && full(g) && full(b)).then(|| {
        let (sr, sg, sb, sa) = (
            color_scale[6],
            color_scale[7],
            color_scale[8],
            color_scale[9],
        );
        (0..n)
            .map(|i| {
                let alpha = if full(a) { a[i] * sa } else { 1.0 };
                let [r, g, b] = [r[i] * sr, g[i] * sg, b[i] * sb]
                    .map(|c| gw_core::color::srgb_to_linear(c.clamp(0.0, 1.0)));
                [r, g, b, alpha.clamp(0.0, 1.0)]
            })
            .collect()
    });
    let mut uvs: Option<Vec<[f32; 2]>> =
        (full(u) && full(v)).then(|| (0..n).map(|i| [u[i], 1.0 - v[i]]).collect());

    // Texture coordinates per face corner: every corner gets its own vertex.
    if corner_uvs.len() == indices.len() {
        let pick = |i: &u32| *i as usize;
        let valid = indices.iter().all(|&i| (i as usize) < n);
        if valid {
            positions = indices.iter().map(|i| positions[pick(i)]).collect();
            normals = normals.map(|nr| indices.iter().map(|i| nr[pick(i)]).collect());
            colors = colors.map(|c| indices.iter().map(|i| c[pick(i)]).collect());
            uvs = Some(std::mem::take(&mut corner_uvs));
            indices = (0..positions.len() as u32).collect();
        }
    }

    let texture = header
        .comments
        .iter()
        .find_map(|c| c.strip_prefix("TextureFile"))
        .map(str::trim)
        .and_then(|file| match resolve(file) {
            Some(bytes) => crate::mesh::decode_texture(file, &bytes)
                .inspect_err(|e| log::warn!("{e}"))
                .ok(),
            None => {
                log::warn!("PLY texture not found: {file}");
                None
            }
        });
    let material = Material {
        name: "PLY".into(),
        roughness: 0.8,
        // PLY has no notion of one-sided faces, and scans are often open.
        double_sided: true,
        base_color_texture: texture.filter(|_| uvs.is_some()).map(TextureRef::new),
        ..Default::default()
    };
    let mut primitive = Primitive::new(positions, normals, indices, Arc::new(material));
    primitive.uvs[0] = uvs;
    primitive.colors = colors;
    Ok(MeshScene::single(Mesh::new("PLY mesh", vec![primitive])))
}

/// The vertex properties [`read_mesh_ply`] reads, by the names different
/// tools give them: position, normal, color with alpha, texture coordinates.
const MESH_VERTEX_COLUMNS: [&[&str]; 12] = [
    &["x"],
    &["y"],
    &["z"],
    &["nx", "normal_x"],
    &["ny", "normal_y"],
    &["nz", "normal_z"],
    &["red", "r", "diffuse_red"],
    &["green", "g", "diffuse_green"],
    &["blue", "b", "diffuse_blue"],
    &["alpha", "a", "diffuse_alpha"],
    &["s", "u", "texture_u", "texture_s"],
    &["t", "v", "texture_v", "texture_t"],
];

/// Reads the vertex `element` into `columns`, one per
/// [`MESH_VERTEX_COLUMNS`] entry (left empty if the file has none), and sets
/// the scale that maps each to 0–1 by its type, for colors.
fn read_vertices(
    body: &mut Body,
    element: &Element,
    columns: &mut [Vec<f32>; 12],
    color_scale: &mut [f32; 12],
) -> Result<(), PlyError> {
    // For each property: which column it fills, if any.
    let slots: Vec<Option<usize>> = element
        .properties
        .iter()
        .map(|p| match p {
            Property::Scalar { name, ty } => {
                let slot = MESH_VERTEX_COLUMNS
                    .iter()
                    .position(|names| names.contains(&name.as_str()))?;
                color_scale[slot] = match ty {
                    ScalarType::U8 => 1.0 / 255.0,
                    ScalarType::U16 => 1.0 / 65535.0,
                    _ => 1.0,
                };
                Some(slot)
            }
            Property::List { .. } => None,
        })
        .collect();
    for (slot, column) in columns.iter_mut().enumerate() {
        if slots.contains(&Some(slot)) {
            column.reserve(element.count);
        }
    }
    for _ in 0..element.count {
        for (p, slot) in element.properties.iter().zip(&slots) {
            match p {
                Property::Scalar { ty, .. } => {
                    let v = body.next(*ty)?;
                    if let Some(slot) = slot {
                        columns[*slot].push(v as f32);
                    }
                }
                Property::List {
                    count_ty, item_ty, ..
                } => {
                    for _ in 0..body.next(*count_ty)? as usize {
                        body.next(*item_ty)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Reads the face `element`, fan-triangulated (exact for the convex
/// polygons PLY files hold in practice), into `indices`, and texture
/// coordinates per corner (as MeshLab writes them), if each face has them,
/// into `corner_uvs`.
fn read_faces(
    body: &mut Body,
    element: &Element,
    indices: &mut Vec<u32>,
    corner_uvs: &mut Vec<[f32; 2]>,
) -> Result<(), PlyError> {
    let mut polygon: Vec<u32> = Vec::new();
    let mut polygon_uvs: Vec<f32> = Vec::new();
    for _ in 0..element.count {
        read_polygon(body, element, &mut polygon, &mut polygon_uvs)?;
        let has_uvs = polygon_uvs.len() == polygon.len() * 2;
        for k in 1..polygon.len().saturating_sub(1) {
            for corner in [0, k, k + 1] {
                indices.push(polygon[corner]);
                if has_uvs {
                    let uv = &polygon_uvs[2 * corner..][..2];
                    corner_uvs.push([uv[0], 1.0 - uv[1]]);
                }
            }
        }
    }
    Ok(())
}

/// Reads one face record: its vertex indices into `polygon` and its texture
/// coordinates (u, v per corner) into `uvs`, both cleared first.
fn read_polygon(
    body: &mut Body,
    element: &Element,
    polygon: &mut Vec<u32>,
    uvs: &mut Vec<f32>,
) -> Result<(), PlyError> {
    polygon.clear();
    uvs.clear();
    for p in &element.properties {
        match p {
            Property::Scalar { ty, .. } => {
                body.next(*ty)?;
            }
            Property::List {
                name,
                count_ty,
                item_ty,
            } => {
                let n = body.next(*count_ty)? as usize;
                // Some(true) for the vertex indices, Some(false) for the
                // texture coordinates.
                let target = match name.as_str() {
                    "vertex_indices" | "vertex_index" => Some(true),
                    "texcoord" => Some(false),
                    _ => None,
                };
                for _ in 0..n {
                    let v = body.next(*item_ty)?;
                    match target {
                        Some(true) => polygon.push(v as u32),
                        Some(false) => uvs.push(v as f32),
                        None => {}
                    }
                }
            }
        }
    }
    Ok(())
}

/// Reads past every record of `element`.
fn skip_element_values(body: &mut Body, element: &Element) -> Result<(), PlyError> {
    for _ in 0..element.count {
        for p in &element.properties {
            match p {
                Property::Scalar { ty, .. } => {
                    body.next(*ty)?;
                }
                Property::List {
                    count_ty, item_ty, ..
                } => {
                    for _ in 0..body.next(*count_ty)? as usize {
                        body.next(*item_ty)?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ply::is_splat_ply;

    #[test]
    fn ascii_mesh_with_colors_and_a_quad() {
        let data = "ply
format ascii 1.0
comment made by hand
element vertex 4
property float x
property float y
property float z
property uchar red
property uchar green
property uchar blue
element face 1
property list uchar int vertex_indices
end_header
0 0 0 255 0 0
1 0 0 255 0 0
1 1 0 255 0 0
0 1 0 255 0 0
4 0 1 2 3
";
        assert!(is_mesh_ply(data.as_bytes()) && !is_splat_ply(data.as_bytes()));
        let scene = read_mesh_ply(data.as_bytes(), &crate::mesh::no_files).unwrap();
        let p = &scene.nodes[0].mesh.as_ref().unwrap().primitives[0];
        assert_eq!(p.indices, [0, 1, 2, 0, 2, 3]);
        assert_eq!(p.colors.as_ref().unwrap()[0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(p.normals[0], [0.0, 0.0, 1.0]);
    }

    #[test]
    fn binary_mesh_with_corner_texcoords_and_texture() {
        let mut data = b"ply
format binary_little_endian 1.0
comment TextureFile tex.png
element vertex 3
property float x
property float y
property float z
element face 1
property list uchar uint vertex_indices
property list uchar float texcoord
end_header
"
        .to_vec();
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            data.extend(v.to_le_bytes());
        }
        data.push(3);
        for i in [0u32, 1, 2] {
            data.extend(i.to_le_bytes());
        }
        data.push(6);
        for t in [0.0f32, 0.0, 1.0, 0.0, 0.0, 1.0] {
            data.extend(t.to_le_bytes());
        }
        let resolve =
            |name: &str| (name == "tex.png").then(|| crate::mesh::tests::png(1, 1, [9; 4]));
        let scene = read_mesh_ply(&data, &resolve).unwrap();
        let p = &scene.nodes[0].mesh.as_ref().unwrap().primitives[0];
        assert_eq!(p.positions.len(), 3);
        assert_eq!(p.uvs[0].as_ref().unwrap()[1], [1.0, 1.0]);
        assert!(p.material.base_color_texture.is_some());
    }
}
