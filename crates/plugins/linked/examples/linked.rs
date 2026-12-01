//! Builds the neighbour graph of a splat file and prints how long it took
//! and the sizes of its islands (groups of linked splats), for tuning
//! `graph::Touching`:
//! `cargo run --release -p gw-plugin-linked --example linked -- scene.ply [opacity]`
//! With `DRAW=islands.png`, also draws the splats' centers seen along each
//! axis: the largest island grey, the others red.

use gw_plugin_api::Progress;
use gw_plugin_api::gw_core::Document;
use gw_plugin_linked::graph::{Graph, Key, Touching};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(input) = args.first() else {
        eprintln!("usage: linked <scene> [opacity]");
        std::process::exit(2);
    };
    let touching = Touching {
        opacity: args
            .get(1)
            .map_or(Touching::default().opacity, |o| o.parse().expect("opacity")),
    };
    let t = std::time::Instant::now();
    let data = std::fs::read(input).expect("read input");
    let cloud = gw_io::read_any(input, &data).expect("parse input").cloud;
    drop(data);
    println!("read {} splats in {:.2?}", cloud.len(), t.elapsed());
    let doc = Document::new(cloud, "scene");

    let t = std::time::Instant::now();
    let progress = Progress::default();
    let key = Key::of(&doc, touching);
    let graph = Graph::build(&doc, key, progress.span(0.0, 1.0)).expect("not cancelled");
    println!(
        "{touching:?}: {} links ({:.1} a splat) in {:.2?}",
        graph.links(),
        2.0 * graph.links() as f64 / graph.len().max(1) as f64,
        t.elapsed()
    );
    let lonely = (0..graph.len())
        .filter(|&i| graph.neighbours(i).is_empty())
        .count();
    let sizes = graph.island_sizes();
    let under = |n: usize| sizes.iter().filter(|&&s| s < n).count();
    println!(
        "{} islands; largest {:?}; {lonely} splats touch none; islands under 10: {}, under 100: {}, under 1000: {}",
        sizes.len(),
        &sizes[..sizes.len().min(8)],
        under(10),
        under(100),
        under(1000),
    );
    if let Ok(path) = std::env::var("DRAW") {
        draw(&doc, &graph, &path);
    }
}

/// Draws the centers along x, y and z side by side.
fn draw(doc: &Document, graph: &Graph, path: &str) {
    use gw_plugin_api::glam::Vec3;
    const SIZE: u32 = 700;
    let (island, sizes) = graph.islands();
    let largest = (0..sizes.len()).max_by_key(|&k| sizes[k]).unwrap_or(0) as u32;
    let positions = &doc.splats().positions;
    let (center, radius) =
        gw_plugin_api::gw_core::bounds::robust_bounds(positions).expect("splats");
    let mut image = image::RgbImage::from_pixel(SIZE * 3, SIZE, image::Rgb([255, 255, 255]));
    for pass in [true, false] {
        for (i, p) in positions.iter().enumerate() {
            if island[i] == u32::MAX || (island[i] == largest) != pass {
                continue;
            }
            let p = (Vec3::from(*p) - center) / (radius * 1.2);
            for (view, (u, v)) in [(p.y, p.z), (p.x, p.z), (p.x, p.y)].into_iter().enumerate() {
                let x = ((u * 0.5 + 0.5) * SIZE as f32) as i64;
                let y = ((v * 0.5 + 0.5) * SIZE as f32) as i64;
                if (0..SIZE as i64).contains(&x) && (0..SIZE as i64).contains(&y) {
                    let pixel = image.get_pixel_mut(view as u32 * SIZE + x as u32, y as u32);
                    *pixel = if pass {
                        image::Rgb([
                            pixel[0].saturating_sub(6),
                            pixel[1].saturating_sub(6),
                            pixel[2].saturating_sub(6),
                        ])
                    } else {
                        image::Rgb([220, 0, 0])
                    };
                }
            }
        }
    }
    image.save(path).expect("write image");
    println!("drew {path}");
}
