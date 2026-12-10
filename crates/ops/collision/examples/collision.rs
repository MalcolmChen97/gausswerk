//! Builds walking collision for a splat file and prints how long it took and
//! what it holds, for tuning `gw_op_collision`:
//! `cargo run --release -p gw-op-collision --example collision -- scene.ply [cell] [up]`
//! (`cell` in scene units, default 1 % of the scene's height; `up` is
//! `+y`, `-y` (default, as COLMAP), `+z` or `-z`). Builds the tiles around
//! the scene's middle, as walking there would; `ALL=1` builds every tile
//! (one at a time, keeping only the result).

use glam::{Quat, Vec3};
use gw_core::Document;
use gw_core::bounds::robust_bounds;
use gw_op_collision::{CollisionGrid, CollisionParams, CollisionSource, TILE, tiles_around};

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
    drop(data);
    let cloud = imported.cloud;
    println!("read {} splats in {:.2?}", cloud.len(), t.elapsed());

    let points: Vec<[f32; 3]> = cloud
        .positions
        .iter()
        .map(|&p| (frame * Vec3::from(p)).into())
        .collect();
    let (center, radius) = robust_bounds(&points).expect("splats");
    drop(points);
    println!("bulk of the scene: center {center:.2}, radius {radius:.2} (up = +Y here)");
    let cell = args
        .get(1)
        .map(|c| c.parse::<f32>().expect("cell size"))
        .unwrap_or(radius * 0.01);

    let doc = Document::new(cloud, "scene");
    let t = std::time::Instant::now();
    let params = CollisionParams::with_cell(cell);
    let source = CollisionSource::new(&doc, frame, &params);
    let tiles = source.tiles();
    println!(
        "cell {cell:.4} (tiles of {:.2}): source of {} splats, {:.0} MB, {} tiles with content, in {:.2?}",
        TILE as f32 * cell,
        source.footprints(),
        source.memory() as f64 / 1e6,
        tiles.len(),
        t.elapsed()
    );

    let mut grid = CollisionGrid::new(&source);
    let keys: Vec<_> = if std::env::var_os("ALL").is_some() {
        tiles
    } else {
        tiles_around(center, TILE as f32 * cell, cell).collect()
    };
    let t = std::time::Instant::now();
    let mut slowest = std::time::Duration::ZERO;
    for &key in &keys {
        let t = std::time::Instant::now();
        let tile = source.build_tile(key);
        slowest = slowest.max(t.elapsed());
        grid.insert(tile);
    }
    println!(
        "{} tiles: {} solid cells, built in {:.2?} (slowest tile {slowest:.2?})",
        keys.len(),
        grid.solid_cells(),
        t.elapsed()
    );

    // Ground under a few points around the center, from far above.
    let top = center.y + 2.0 * radius;
    let reach = 0.5 * TILE as f32 * cell;
    for dx in [-1.0, 0.0, 1.0] {
        for dz in [-1.0, 0.0, 1.0] {
            let p = center + Vec3::new(dx, 0.0, dz) * reach;
            let ground = grid.ground(p, 2.0 * cell, top, f32::NEG_INFINITY);
            println!("  ground at ({:.2}, {:.2}): {ground:.3?}", p.x, p.z);
        }
    }
}
