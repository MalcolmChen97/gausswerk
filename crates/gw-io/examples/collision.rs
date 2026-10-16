//! Builds the walking collision grid for a splat file and prints how long it
//! took and what it holds, for tuning `gw_core::collision`:
//! `cargo run --release -p gw-io --example collision -- scene.ply [cell] [up]`
//! (`cell` in scene units, default 1 % of the scene's height; `up` is
//! `+y`, `-y` (default, as COLMAP), `+z` or `-z`).

use glam::{Quat, Vec3};
use gw_core::collision::{CollisionGrid, CollisionParams};
use gw_core::{Document, bounds::robust_bounds};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(input) = args.first() else {
        eprintln!("usage: collision <scene> [cell] [up]");
        std::process::exit(2);
    };
    let up = args.get(2).map_or("-y", String::as_str);
    use std::f32::consts::{FRAC_PI_2, PI};
    let frame = match up {
        "+y" => Quat::IDENTITY,
        "-y" => Quat::from_rotation_x(PI),
        "+z" => Quat::from_rotation_x(-FRAC_PI_2),
        "-z" => Quat::from_rotation_x(FRAC_PI_2),
        _ => panic!("up must be +y, -y, +z or -z"),
    };

    let t = std::time::Instant::now();
    let data = std::fs::read(input).expect("read input");
    let imported = gw_io::read_any(input, &data).expect("parse input");
    let cloud = imported.cloud;
    println!("read {} splats in {:.2?}", cloud.len(), t.elapsed());

    let points: Vec<[f32; 3]> = cloud
        .positions
        .iter()
        .map(|&p| (frame * Vec3::from(p)).into())
        .collect();
    let (center, radius) = robust_bounds(&points).expect("splats");
    println!("bulk of the scene: center {center:.2}, radius {radius:.2} (up = +Y here)");
    let cell = args
        .get(1)
        .map(|c| c.parse::<f32>().expect("cell size"))
        .unwrap_or(radius * 0.01);

    let doc = Document::new(cloud, "scene");
    let t = std::time::Instant::now();
    let grid = CollisionGrid::build(&doc, frame, &CollisionParams::with_cell(cell));
    println!(
        "cell {cell:.4}: {} solid cells, built in {:.2?}",
        grid.solid_cells(),
        t.elapsed()
    );

    // Ground under a few points around the center, from far above.
    let top = center.y + 2.0 * radius;
    for dx in [-0.5, 0.0, 0.5] {
        for dz in [-0.5, 0.0, 0.5] {
            let p = center + Vec3::new(dx, 0.0, dz) * radius;
            let ground = grid.ground(p, 2.0 * cell, top, f32::NEG_INFINITY);
            println!("  ground at ({:.2}, {:.2}): {ground:.3?}", p.x, p.z);
        }
    }
}
