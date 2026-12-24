//! Two mesh formats. ASCII STL (`.stl`), read and written: triangles as
//! text, as CAD programs and 3D printers' slicers write them (binary STL,
//! which has no reliable header to tell it by, isn't read). And mesh lists
//! (`.gwlist`, made up for this example), which place STL files from the
//! list's folder in a scene, with a color or a PPM image as their material:
//!
//! ```text
//! gwlist
//! color 255 128 0          # sRGB, 0 to 255, for the meshes after it
//! texture wood.ppm         # or an image, seen from above
//! stl parts/leg.stl 1 0 0  # a node at x y z (none: the origin)
//! ```
//!
//! A list fetches the files it names through the `resolver` it's lent,
//! which only reaches the list's folder and the folders under it.

use std::collections::HashMap;
use std::fmt::Write;

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::files::Resolver;
use crate::gausswerk::plugin::mesh_io::{
    AlphaMode, Material, MeshBuilder, MeshScene, Node, Texture, TextureRef, Vertices, Wrap,
};
use crate::gausswerk::plugin::splat_io::{Output, Source};

/// Triangles sent to or read from the host per call.
const TRIANGLES: u32 = 1 << 15;

pub(crate) fn register(app: &Registrar) -> Result<(), String> {
    let stl = app.add_mesh_format("stl", "STL (ASCII)", &["stl".into()], true, true)?;
    // Binary STL files may start with "solid" too: `sniff_mesh` tells.
    stl.set_magic(b"solid")?;
    stl.set_sniffed()?;
    // STL says nothing of which way is up (printers' files are Z up): the
    // scene is written with its own axes.
    stl.set_y_up(false)?;
    let list = app.add_mesh_format(
        "gwlist",
        "Mesh list (.gwlist)",
        &["gwlist".into()],
        true,
        false,
    )?;
    list.set_magic(b"gwlist")?;
    if cfg!(feature = "misbehave") {
        let extensions = ["misbehave-mesh".into()];
        let misbehaving =
            app.add_mesh_format("misbehave", "Misbehaving mesh", &extensions, true, false)?;
        misbehaving.set_magic(b"misbehave-mesh:")?;
    }
    Ok(())
}

/// How much of a file is read to tell its format.
const HEAD: u32 = 1024;

pub(crate) fn sniff_mesh(format: &str, file: &Source) -> bool {
    match format {
        "stl" => file.read(0, HEAD).is_ok_and(|head| is_ascii_stl(&head)),
        _ => false,
    }
}

/// Whether `head`, the start of a file that begins with `solid`, is an ASCII
/// STL's: a facet, or the end of a solid without any, is on the next line. A
/// binary one has 80 bytes of anything, then numbers.
fn is_ascii_stl(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.lines().skip(1).map(str::trim_start);
    let next = lines.find(|line| !line.is_empty());
    next.is_some_and(|line| line.starts_with("facet") || line.starts_with("endsolid"))
}

pub(crate) fn read_mesh(
    format: String,
    file: &Source,
    out: &MeshBuilder,
    files: &Resolver,
) -> Result<(), String> {
    let data = Reader::read_all(file)?;
    match format.as_str() {
        "stl" => {
            let mesh = out.add_mesh(&stl_name(&data))?;
            read_stl(&data, out, mesh, None)
        }
        "gwlist" => read_list(&data, out, files),
        "misbehave" if cfg!(feature = "misbehave") => misbehave(&data, out, files),
        _ => Err(format!("no mesh format {format}")),
    }
}

pub(crate) fn write_mesh(format: String, scene: &MeshScene, out: &Output) -> Result<(), String> {
    match format.as_str() {
        "stl" => write_stl(scene, out),
        _ => Err(format!("no mesh format {format} to write")),
    }
}

fn no_vertices() -> Vertices {
    Vertices {
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        uvs2: Vec::new(),
        colors: Vec::new(),
    }
}

/// The name after `solid`, or "STL".
fn stl_name(data: &[u8]) -> String {
    let text = String::from_utf8_lossy(&data[..data.len().min(200)]);
    let first = text.lines().next().unwrap_or("");
    let name = first.trim().strip_prefix("solid").unwrap_or("").trim();
    if name.is_empty() { "STL" } else { name }.into()
}

/// Reads an ASCII STL's triangles into a primitive of mesh `mesh` drawn
/// with `material`, a chunk at a time. Each triangle has its own three
/// vertices, as STL stores them, so the normals worked out are flat.
fn read_stl(
    data: &[u8],
    out: &MeshBuilder,
    mesh: u32,
    material: Option<(u32, bool)>,
) -> Result<(), String> {
    let text = std::str::from_utf8(data)
        .map_err(|_| "not a text STL (binary STL files aren't read)".to_string())?;
    let mut words = text.split_whitespace();
    if words.next() != Some("solid") {
        return Err("not an ASCII STL: no `solid` at the start".into());
    }
    let (material, textured) = material.unzip();
    let primitive = out.add_primitive(mesh, material)?;
    let mut positions = Vec::new();
    let mut corners = 0;
    // Sends the vertices gathered, and their triangles (vertex numbers
    // count from the primitive's first: `corners` is how many were read).
    let send = |positions: &mut Vec<f32>, corners: u32| -> Result<(), String> {
        if positions.is_empty() {
            return Ok(());
        }
        let first = corners - positions.len() as u32 / 3;
        let uvs = if textured == Some(true) {
            from_above(positions)
        } else {
            Vec::new()
        };
        out.add_vertices(
            mesh,
            primitive,
            &Vertices {
                positions: std::mem::take(positions),
                uvs,
                ..no_vertices()
            },
        )?;
        let indices: Vec<u32> = (first..corners).collect();
        out.add_triangles(mesh, primitive, &indices)
    };
    while let Some(word) = words.next() {
        if word != "vertex" {
            continue;
        }
        for _ in 0..3 {
            let value = words.next().ok_or("the file ends inside a vertex")?;
            let value: f32 = value
                .parse()
                .map_err(|_| format!("vertex {corners}: {value} isn't a number"))?;
            positions.push(value);
        }
        corners += 1;
        if corners % (3 * TRIANGLES) == 0 {
            send(&mut positions, corners)?;
        }
    }
    if corners % 3 != 0 {
        return Err(format!("{corners} vertices: not three per triangle"));
    }
    send(&mut positions, corners)
}

/// Texture coordinates for `positions` (x, y, z each) seen from above: x
/// and z over their range, so an image covers the mesh's top. (Per chunk:
/// a mesh in several chunks gets an image per chunk.)
fn from_above(positions: &[f32]) -> Vec<f32> {
    let range = |axis: usize| {
        let values = positions.iter().skip(axis).step_by(3);
        let lo = values.clone().copied().fold(f32::INFINITY, f32::min);
        let hi = values.copied().fold(f32::NEG_INFINITY, f32::max);
        (lo, (hi - lo).max(1e-6))
    };
    let ((x0, dx), (z0, dz)) = (range(0), range(2));
    positions
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|[x, _, z]| [(x - x0) / dx, (z - z0) / dz])
        .collect()
}

/// `name` as an STL has names, a word; none for one that's blank.
fn one_word(name: &str) -> Option<String> {
    let words: Vec<_> = name.split_whitespace().collect();
    (!words.is_empty()).then(|| words.join("_"))
}

/// Writes every node's mesh, in the scene's space, one facet per triangle:
/// each primitive a `solid` named after its material, or the material's
/// texture, as tools that keep an STL's parts apart read it. An STL holds no colors or images: the
/// textures left out are logged.
fn write_stl(scene: &MeshScene, out: &Output) -> Result<(), String> {
    let world = scene.world_transforms();
    let meshes = scene.meshes();
    let materials = scene.materials();
    let textures = scene.texture_count();
    if textures > 0 {
        log(&format!(
            "STL holds no images: {textures} textures left out"
        ));
    }
    let mut text = String::new();
    for (node, m) in scene.nodes().iter().zip(world.as_chunks::<16>().0) {
        let Some(mesh) = node.mesh else {
            continue;
        };
        for (p, info) in meshes[mesh as usize].primitives.iter().enumerate() {
            let material = materials.get(info.material as usize);
            let name = material.and_then(|m| {
                let texture = || scene.texture(m.base_color_texture.as_ref()?.texture);
                one_word(&m.name).or_else(|| one_word(&texture()?.name))
            });
            let name = name.unwrap_or_else(|| "gausswerk".into());
            out.write(format!("solid {name}\n").as_bytes())?;
            let positions = scene
                .vertices(mesh, p as u32, 0, info.vertex_count)
                .positions;
            let positions = positions.as_chunks::<3>().0;
            for start in (0..info.triangle_count).step_by(TRIANGLES as usize) {
                text.clear();
                let indices = scene.triangles(mesh, p as u32, start, TRIANGLES);
                for triangle in indices.as_chunks::<3>().0 {
                    let [a, b, c] = triangle.map(|i| transform(m, positions[i as usize]));
                    let [nx, ny, nz] = normal(a, b, c);
                    writeln!(text, "facet normal {nx} {ny} {nz}\nouter loop").unwrap();
                    for [x, y, z] in [a, b, c] {
                        writeln!(text, "vertex {x} {y} {z}").unwrap();
                    }
                    text.push_str("endloop\nendfacet\n");
                }
                out.write(text.as_bytes())?;
            }
            out.write(format!("endsolid {name}\n").as_bytes())?;
        }
    }
    Ok(())
}

/// `p` moved by the 4x4 matrix `m` (column by column).
fn transform(m: &[f32; 16], [x, y, z]: [f32; 3]) -> [f32; 3] {
    let row = |r: usize| m[r] * x + m[4 + r] * y + m[8 + r] * z + m[12 + r];
    [row(0), row(1), row(2)]
}

/// The unit normal of the triangle `a b c`, counter-clockwise seen from
/// the front.
fn normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let (u, v) = (
        [0, 1, 2].map(|k| b[k] - a[k]),
        [0, 1, 2].map(|k| c[k] - a[k]),
    );
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let len = n.iter().map(|v| v * v).sum::<f32>().sqrt();
    if len > 0.0 { n.map(|v| v / len) } else { n }
}

/// What the meshes after a `color` or `texture` line are drawn with.
enum Look {
    Plain,
    Color([f32; 3]),
    Texture(String),
}

fn read_list(data: &[u8], out: &MeshBuilder, files: &Resolver) -> Result<(), String> {
    let text = std::str::from_utf8(data).map_err(|_| "not a text file".to_string())?;
    let mut look = Look::Plain;
    // The material for `look`, once a mesh needs it.
    let mut material = None;
    // Each file's mesh, by its path and material: shown by several nodes
    // if listed again.
    let mut meshes: HashMap<(String, Option<u32>), u32> = HashMap::new();
    for (n, line) in text.lines().enumerate().skip(1) {
        let line = line.split('#').next().unwrap_or("").trim();
        let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let at = |e: String| format!("line {}: {e}", n + 1);
        match command {
            "" => {}
            "color" => {
                let rgb: Vec<f32> = numbers(rest).map_err(at)?;
                let [r, g, b] = rgb[..] else {
                    return Err(at("expected `color r g b`".into()));
                };
                look = Look::Color([r, g, b].map(|c| srgb_to_linear(c / 255.0)));
                material = None;
            }
            "texture" => {
                look = Look::Texture(rest.into());
                material = None;
            }
            "stl" => {
                let (path, offset) = path_and_numbers(rest).map_err(at)?;
                let material = match material {
                    Some(m) => m,
                    None => *material.insert(add_material(&look, out, files).map_err(at)?),
                };
                let textured = matches!(look, Look::Texture(_));
                let key = (path.clone(), material);
                let mesh = match meshes.get(&key) {
                    Some(&mesh) => mesh,
                    None => {
                        let data = files.resolve(&path).map_err(at)?;
                        let mesh = out.add_mesh(&path)?;
                        let used = material.map(|m| (m, textured));
                        read_stl(&data, out, mesh, used).map_err(|e| at(format!("{path}: {e}")))?;
                        meshes.insert(key, mesh);
                        mesh
                    }
                };
                let [x, y, z] = match offset[..] {
                    [] => [0.0; 3],
                    [x, y, z] => [x, y, z],
                    _ => return Err(at("expected `stl path` or `stl path x y z`".into())),
                };
                let mut transform = [0.0; 16];
                for k in [0, 5, 10, 15] {
                    transform[k] = 1.0;
                }
                transform[12..15].copy_from_slice(&[x, y, z]);
                out.add_node(&Node {
                    name: path,
                    parent: None,
                    transform: transform.to_vec(),
                    mesh: Some(mesh),
                })?;
            }
            _ => return Err(at(format!("{command}: not color, texture or stl"))),
        }
    }
    Ok(())
}

/// A path, then numbers after it. A path may hold spaces, so the numbers
/// are taken from the end (but the first word is always the path's).
fn path_and_numbers(rest: &str) -> Result<(String, Vec<f32>), String> {
    let words: Vec<&str> = rest.split_whitespace().collect();
    if words.is_empty() {
        return Err("no path".into());
    }
    let numbers = words[1..]
        .iter()
        .rev()
        .take_while(|w| w.parse::<f32>().is_ok())
        .count();
    let (path, numbers) = words.split_at(words.len() - numbers);
    let values = numbers.iter().map(|w| w.parse().unwrap()).collect();
    Ok((path.join(" "), values))
}

fn numbers(text: &str) -> Result<Vec<f32>, String> {
    text.split_whitespace()
        .map(|w| w.parse().map_err(|_| format!("{w} isn't a number")))
        .collect()
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The material `look` asks for; none for plain meshes.
fn add_material(look: &Look, out: &MeshBuilder, files: &Resolver) -> Result<Option<u32>, String> {
    let (name, color, texture) = match look {
        Look::Plain => return Ok(None),
        Look::Color([r, g, b]) => ("color".to_string(), (*r, *g, *b, 1.0), None),
        Look::Texture(path) => {
            // The meshes can go without: the app warns that they do.
            let Ok(data) = files.resolve(path) else {
                out.leave_out(&format!("texture {path} not found"))?;
                return Ok(None);
            };
            let texture = read_ppm(path, &data).map_err(|e| format!("{path}: {e}"))?;
            let texture = out.add_texture(&texture)?;
            let used = TextureRef {
                texture,
                uv_set: 0,
                wrap_u: Wrap::ClampToEdge,
                wrap_v: Wrap::ClampToEdge,
                nearest: false,
            };
            (path.clone(), (1.0, 1.0, 1.0, 1.0), Some(used))
        }
    };
    out.add_material(&Material {
        name,
        base_color: color,
        base_color_texture: texture,
        metallic: 0.0,
        roughness: 0.8,
        metallic_roughness_texture: None,
        normal_texture: None,
        normal_scale: 1.0,
        occlusion_texture: None,
        occlusion_strength: 1.0,
        emissive: (0.0, 0.0, 0.0),
        emissive_texture: None,
        alpha_mode: AlphaMode::Opaque,
        double_sided: false,
        unlit: false,
    })
    .map(Some)
}

/// A PPM image (`P3` as text, or `P6` as bytes), decoded here: the host
/// takes pixels, not image files.
fn read_ppm(name: &str, data: &[u8]) -> Result<Texture, String> {
    // The header's four words, each followed by whitespace; comments from
    // `#` to the end of the line.
    let mut at = 0;
    let mut word = || -> Result<&str, String> {
        loop {
            while data.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            if data.get(at) == Some(&b'#') {
                while data.get(at).is_some_and(|&b| b != b'\n') {
                    at += 1;
                }
                continue;
            }
            let start = at;
            while data.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
                at += 1;
            }
            return std::str::from_utf8(&data[start..at])
                .ok()
                .filter(|w| !w.is_empty())
                .ok_or_else(|| "a broken PPM header".to_string());
        }
    };
    let magic = word()?;
    let [width, height, max] = [word()?, word()?, word()?].map(|w| w.parse::<u32>().unwrap_or(0));
    if !matches!(magic, "P3" | "P6") || width == 0 || height == 0 || !(1..=255).contains(&max) {
        return Err("not an 8-bit PPM image".into());
    }
    let count = width as usize * height as usize * 3;
    let samples: Vec<u32> = if magic == "P6" {
        // One whitespace byte, then the pixels.
        let pixels = data.get(at + 1..at + 1 + count).ok_or("too few pixels")?;
        pixels.iter().map(|&b| b as u32).collect()
    } else {
        let rest = std::str::from_utf8(&data[at..]).map_err(|_| "not text")?;
        let samples: Result<Vec<u32>, _> = rest
            .split_whitespace()
            .take(count)
            .map(str::parse)
            .collect();
        samples.map_err(|_| "a pixel that isn't a number")?
    };
    if samples.len() != count {
        return Err("too few pixels".into());
    }
    let pixels = samples
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|rgb| {
            let [r, g, b] = rgb.map(|c| (c.min(max) * 255 / max) as u8);
            [r, g, b, 255]
        })
        .collect();
    Ok(Texture {
        name: name.into(),
        width,
        height,
        pixels,
    })
}

/// For the host's tests: a file that says how to misbehave.
fn misbehave(data: &[u8], out: &MeshBuilder, files: &Resolver) -> Result<(), String> {
    let text = std::str::from_utf8(data).map_err(|_| "not text".to_string())?;
    let text = text.strip_prefix("misbehave-mesh:").unwrap_or(text);
    let (how, arg) = text.split_once(' ').unwrap_or((text, ""));
    // A primitive with a triangle's worth of vertices, for the cases that
    // add to one.
    let triangle = || -> Result<(u32, u32), String> {
        let mesh = out.add_mesh("bad")?;
        let primitive = out.add_primitive(mesh, None)?;
        let positions = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        out.add_vertices(
            mesh,
            primitive,
            &Vertices {
                positions,
                ..no_vertices()
            },
        )?;
        Ok((mesh, primitive))
    };
    match how {
        // What the resolver says about `arg`.
        "resolve" => Err(match files.resolve(arg) {
            Ok(bytes) => format!("read {} bytes", bytes.len()),
            Err(e) => e,
        }),
        // The same file again and again, until it's refused.
        "many" => {
            let mut n = 0;
            loop {
                if let Err(e) = files.resolve(arg) {
                    return Err(format!("after {n}: {e}"));
                }
                n += 1;
            }
        }
        // A triangle naming a fourth vertex.
        "indices" => {
            let (mesh, primitive) = triangle()?;
            out.add_triangles(mesh, primitive, &[0, 1, 3])
        }
        // Two normals for one position.
        "lists" => {
            let (mesh, primitive) = triangle()?;
            out.add_vertices(
                mesh,
                primitive,
                &Vertices {
                    positions: vec![0.0; 3],
                    normals: vec![0.0; 6],
                    ..no_vertices()
                },
            )
        }
        "nan" => {
            let (mesh, primitive) = triangle()?;
            out.add_vertices(
                mesh,
                primitive,
                &Vertices {
                    positions: vec![0.0, f32::NAN, 0.0],
                    ..no_vertices()
                },
            )
        }
        // 3 bytes for 4 pixels.
        "texture" => out
            .add_texture(&Texture {
                name: "bad".into(),
                width: 2,
                height: 2,
                pixels: vec![0; 3],
            })
            .map(drop),
        "node" => out
            .add_node(&Node {
                name: "orphan".into(),
                parent: Some(5),
                transform: vec![0.0; 16],
                mesh: None,
            })
            .map(drop),
        // More and more, until the host says no.
        "grow" => {
            let (mesh, primitive) = triangle()?;
            let positions = vec![0.0; 3 << 16];
            loop {
                out.add_vertices(
                    mesh,
                    primitive,
                    &Vertices {
                        positions: positions.clone(),
                        ..no_vertices()
                    },
                )?;
            }
        }
        _ => {
            Err("misbehave-mesh: resolve, many, indices, lists, nan, texture, node or grow".into())
        }
    }
}
