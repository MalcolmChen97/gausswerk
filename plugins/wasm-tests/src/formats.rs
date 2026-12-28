//! A splat format and a mesh format whose files say, after their first bytes,
//! how reading them goes wrong.

use gausswerk_plugin::files::Resolver;
use gausswerk_plugin::mesh_io::{MeshBuilder, Node, Texture, Vertices};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::splat_io::{CloudBuilder, Source, Splats};

/// What the files start with.
const SPLATS: &str = "misbehave:";
const MESH: &str = "misbehave-mesh:";

pub(crate) fn register(app: &Registrar) -> Result<(), String> {
    let splats = app.add_format("splats", "Misbehaving", &["misbehave".into()], true, false)?;
    splats.set_magic(SPLATS.as_bytes())?;
    splats.set_sniffed()?;
    let extensions = ["misbehave-mesh".into()];
    let mesh = app.add_mesh_format("mesh", "Misbehaving mesh", &extensions, true, false)?;
    mesh.set_magic(MESH.as_bytes())
}

/// Every file that starts as the format's do is its own, but one the plugin
/// crashes on.
pub(crate) fn sniff(file: &Source) -> bool {
    let head = file.read(0, 64).unwrap_or_default();
    assert!(!head.ends_with(b"sniff"), "misbehaving");
    true
}

pub(crate) fn read(file: &Source, out: &CloudBuilder) -> Result<(), String> {
    match Reader::read_all(file)?.strip_prefix(SPLATS.as_bytes()) {
        Some(b"name") => Err(format!("I'm {:?}", file.name())),
        Some(b"loop") => loop {
            std::hint::black_box(());
        },
        // Two opacities, one position.
        Some(b"lists") => out.add(&Splats {
            positions: vec![0.0; 3],
            opacities: vec![0.0; 2],
            ..Splats::default()
        }),
        // More and more, until the host says no.
        Some(b"grow") => {
            let n = CHUNK as usize;
            let splats = Splats {
                positions: vec![0.0; 3 * n],
                scales: vec![0.0; 3 * n],
                rotations: vec![0.5; 4 * n],
                opacities: vec![0.0; n],
                colors: vec![0.0; 3 * n],
                sh_rest: Vec::new(),
            };
            loop {
                out.add(&splats)?;
            }
        }
        _ => Err("misbehave: name, loop, lists or grow".into()),
    }
}

pub(crate) fn read_mesh(file: &Source, out: &MeshBuilder, files: &Resolver) -> Result<(), String> {
    let data = Reader::read_all(file)?;
    let text = std::str::from_utf8(&data).map_err(|_| "not text".to_string())?;
    let text = text.strip_prefix(MESH).unwrap_or(text);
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
                ..Vertices::default()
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
                    ..Vertices::default()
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
                    ..Vertices::default()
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
                        ..Vertices::default()
                    },
                )?;
            }
        }
        _ => {
            Err("misbehave-mesh: resolve, many, indices, lists, nan, texture, node or grow".into())
        }
    }
}
