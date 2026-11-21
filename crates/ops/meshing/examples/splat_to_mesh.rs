//! Turns a splat file into a mesh (see `gw_op_meshing`), written by
//! extension (.glb or .ply):
//! `cargo run --release -p gw-op-meshing --example splat_to_mesh -- in.spz out.glb [cells: count or size] [object|open]`

use gw_core::Document;
use gw_core::layer::flatten_meshes;
use gw_core::mesh::{Material, Mesh, MeshScene, Primitive};
use gw_core::progress::Progress;
use gw_io::mesh::MeshFormat;
use gw_op_meshing::{Cells, EmptySpace, MeshSettings, MeshSource, Width};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (input, output) = match args.as_slice() {
        [input, output, ..] => (input, output),
        _ => {
            eprintln!(
                "usage: splat_to_mesh <input> <output.glb|ply> [cells: count or size] [object|open]"
            );
            std::process::exit(2);
        }
    };
    let settings = MeshSettings {
        // A whole number is a cell count, anything else a cell size.
        cells: match args.get(2) {
            None => Cells::Count(256),
            Some(r) => match r.parse::<usize>() {
                Ok(n) => Cells::Count(n),
                Err(_) => Cells::Size(r.parse().expect("cells: a count or a size")),
            },
        },
        // In cells.
        simplify: Width::Cells(
            std::env::var("SIMPLIFY").map_or(0.3, |s| s.parse().expect("SIMPLIFY")),
        ),
        ..MeshSettings::default()
    };
    let empty = match args.get(3).map(String::as_str) {
        None | Some("object") => EmptySpace::Outside,
        Some("open") => EmptySpace::Off,
        Some(other) => panic!("unknown mode {other}"),
    };
    let format = MeshFormat::from_name(output).expect("output extension: .glb or .ply");

    let t = std::time::Instant::now();
    let data = std::fs::read(input).expect("read input");
    let imported = gw_io::read_any(input, &data).expect("parse input");
    println!(
        "read {} splats in {:.2?}",
        imported.cloud.len(),
        t.elapsed()
    );

    let t = std::time::Instant::now();
    let doc = Document::new(imported.cloud, "splats");
    let source = MeshSource::gather(&doc).expect("no splats");
    let mesh = source
        .mesh(&settings, empty, Progress::default().span(0.0, 1.0))
        .expect("not cancelled")
        .expect("no surface found");
    let [nx, ny, nz] = mesh.grid;
    println!(
        "meshed in {:.2?}: {} vertices, {} triangles (from {}), {nx} × {ny} × {nz} grid in {} tiles, cell {:.4}, {} pieces dropped",
        t.elapsed(),
        mesh.positions.len(),
        mesh.indices.len() / 3,
        mesh.triangles_before,
        mesh.tiles,
        mesh.cell,
        mesh.pieces_removed
    );

    let mut primitive = Primitive::new(
        mesh.positions,
        None,
        mesh.indices,
        Material::default().into(),
    );
    primitive.colors = Some(mesh.colors);
    let scene = MeshScene::single(Mesh::new("mesh", vec![primitive]));
    let doc = Document::with_layer(gw_core::Layer::mesh("mesh", scene));
    let flat = flatten_meshes(&doc);
    let file = std::fs::File::create(output).expect("create output");
    let mut out = std::io::BufWriter::new(file);
    gw_io::mesh::write_mesh(format, &flat, &mut out).expect("write");
    println!("wrote {output}");
}
