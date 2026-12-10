//! Separates the object in the middle of a scene (a bag on a floor, say)
//! from strokes made up for it, and draws the result, for tuning
//! `separate::Cues`:
//! `cargo run --release -p gw-plugin-linked --example separate -- scene.ply out.png [cue=weight ...]`
//! The floor is the plane most splats lie in, and the object what stands on
//! it near the scene's middle. The object's stroke crosses it as a stroke
//! seen from above would (the top splats along a line); the surroundings'
//! is a ring of the floor around it. The drawing shows it from above and
//! two sides: the object's side red, the strokes green and blue.

use std::collections::HashMap;

use gw_plugin_api::Progress;
use gw_plugin_api::glam::{Mat3, Vec3};
use gw_plugin_api::gw_core::Document;
use gw_plugin_api::gw_core::bounds::robust_bounds;
use gw_plugin_api::gw_core::encoding::sh_dc_to_rgb;
use gw_plugin_linked::graph::{Graph, Touching, bit};
use gw_plugin_linked::separate::{Cues, Side, Split, Stroke};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(input), Some(output)) = (args.first(), args.get(1)) else {
        eprintln!("usage: separate <scene> <out.png> [cue=weight ...]");
        std::process::exit(2);
    };
    let cues = parse_cues(&args[2..]);
    let data = std::fs::read(input).expect("read input");
    let cloud = gw_io::read_any(input, &data).expect("parse input").cloud;
    drop(data);
    let doc = Document::new(cloud, "scene");
    let progress = Progress::default();
    let graph = Graph::for_doc(&doc, Touching::default(), None, progress.span(0.0, 1.0)).unwrap();

    let scene = Scene::new(&doc);
    let seeds = scene.strokes();
    let count = |side| seeds.iter().filter(|s| s.1 == side).count();
    println!(
        "{cues:?}: {} object seeds, {} surroundings seeds",
        count(Side::Object),
        count(Side::Surroundings)
    );
    // The strokes as a user would make them: the object's, then the
    // surroundings' ring in three, the last a stroke added to the split.
    let ring: Vec<u32> = seeds
        .iter()
        .filter(|s| s.1 == Side::Surroundings)
        .map(|s| s.0)
        .collect();
    let third = ring.len().div_ceil(3).max(1);
    let strokes: Vec<Stroke> = std::iter::once(Stroke {
        side: Side::Object,
        splats: seeds
            .iter()
            .filter(|s| s.1 == Side::Object)
            .map(|s| s.0)
            .collect(),
    })
    .chain(ring.chunks(third).map(|chunk| Stroke {
        side: Side::Surroundings,
        splats: chunk.into(),
    }))
    .collect();
    let t = std::time::Instant::now();
    let mut split = Split::new(&doc, graph.clone(), progress.span(0.0, 1.0)).unwrap();
    println!("features in {:.2?}", t.elapsed());
    let last = strokes.len() - 1;
    let t = std::time::Instant::now();
    split
        .take_in(&strokes[..last], &cues, progress.span(0.0, 1.0))
        .unwrap();
    println!("split in {:.2?}", t.elapsed());
    let t = std::time::Instant::now();
    split
        .take_in(&strokes, &cues, progress.span(0.0, 1.0))
        .unwrap();
    println!("a stroke added in {:.2?}", t.elapsed());
    let object = split.object();
    let on = (0..doc.len()).filter(|&i| bit(&object, i)).count();
    println!("{on} splats on the object's side");
    scene.draw(&doc, &graph, &object, &seeds, output);
}

fn parse_cues(args: &[String]) -> Cues {
    let mut cues = Cues::default();
    for arg in args {
        let (name, value) = arg.split_once('=').expect("cue=weight");
        let value: f32 = value.parse().expect("weight");
        let cue = match name {
            "color" => &mut cues.color,
            "lightness" => &mut cues.lightness,
            "orientation" => &mut cues.orientation,
            "crease" => &mut cues.crease,
            "size" => &mut cues.size,
            "opacity" => &mut cues.opacity,
            _ => panic!("no cue {name}"),
        };
        *cue = value;
    }
    cues
}

/// Where the floor and the object are.
struct Scene {
    positions: Vec<Vec3>,
    radius: f32,
    /// The object's middle, on the floor, and the floor's normal.
    center: Vec3,
    up: Vec3,
    across: [Vec3; 2],
}

impl Scene {
    fn new(doc: &Document) -> Self {
        let positions: Vec<Vec3> = doc.splats().positions.iter().map(|&p| p.into()).collect();
        let (middle, radius) = robust_bounds(&doc.splats().positions).expect("splats");
        let up = floor_normal(&positions, middle);
        let mut scene = Self {
            positions,
            radius,
            center: middle,
            up,
            across: [
                up.any_orthonormal_vector(),
                up.cross(up.any_orthonormal_vector()),
            ],
        };
        // The floor: the most common height near the middle.
        const BINS: usize = 400;
        let mut counts = [0usize; BINS];
        let bin = |h: f32| (((h / radius) * 0.5 + 0.5) * BINS as f32) as usize;
        for &p in scene
            .positions
            .iter()
            .filter(|&&p| scene.across(p) < 0.5 * radius)
        {
            if let Some(c) = counts.get_mut(bin(scene.height(p))) {
                *c += 1;
            }
        }
        let peak = (0..BINS).max_by_key(|&b| counts[b]).unwrap_or(0);
        let floor = ((peak as f32 + 0.5) / BINS as f32 * 2.0 - 1.0) * radius;
        scene.center += up * floor;
        // Up is the side more stands on than hangs below. (`near` is a
        // copy: the closure reading `scene` would otherwise hold a borrow of
        // it while `scene.up` changes.)
        let near: Vec<Vec3> = scene
            .positions
            .iter()
            .copied()
            .filter(|&p| scene.across(p) < 0.3 * radius)
            .collect();
        let above: f32 = near
            .iter()
            .map(|&p| scene.height(p))
            .filter(|h| h.abs() > 0.03 * radius)
            .map(f32::signum)
            .sum();
        if above < 0.0 {
            scene.up = -up;
        }
        // The object's middle: that of what stands near the middle.
        let standing: Vec<Vec3> = near
            .into_iter()
            .filter(|&p| scene.height(p) > 0.03 * radius)
            .collect();
        let mean = standing.iter().sum::<Vec3>() / standing.len().max(1) as f32;
        scene.center = mean - scene.up * scene.height(mean);
        scene
    }

    fn height(&self, p: Vec3) -> f32 {
        (p - self.center).dot(self.up)
    }

    fn across(&self, p: Vec3) -> f32 {
        let d = p - self.center;
        (d - self.up * d.dot(self.up)).length()
    }

    /// Coordinates across the floor.
    fn plan(&self, p: Vec3) -> (f32, f32) {
        let d = p - self.center;
        (d.dot(self.across[0]), d.dot(self.across[1]))
    }

    fn strokes(&self) -> Vec<(u32, Side)> {
        let r = self.radius;
        // In each cell along a line through the object's middle, the
        // highest splat and those just below it.
        let cell = 0.01 * r;
        let in_line = |p: Vec3| {
            let (a, b) = self.plan(p);
            b.abs() < 0.02 * r && a.abs() < 0.3 * r && self.height(p) > 0.02 * r
        };
        let cell_of = |p: Vec3| {
            let (a, b) = self.plan(p);
            ((a / cell).floor() as i32, (b / cell).floor() as i32)
        };
        let mut highest = HashMap::<(i32, i32), f32>::new();
        for &p in self.positions.iter().filter(|&&p| in_line(p)) {
            let top = highest.entry(cell_of(p)).or_insert(f32::MIN);
            *top = top.max(self.height(p));
        }
        let object = self.positions.iter().enumerate().filter(|&(_, &p)| {
            in_line(p)
                && highest
                    .get(&cell_of(p))
                    .is_some_and(|&h| self.height(p) > h - 0.005 * r)
        });
        let ring = self.positions.iter().enumerate().filter(|&(_, &p)| {
            (0.35 * r..0.4 * r).contains(&self.across(p)) && self.height(p).abs() < 0.01 * r
        });
        object
            .map(|(i, _)| (i as u32, Side::Object))
            .chain(ring.step_by(3).map(|(i, _)| (i as u32, Side::Surroundings)))
            .collect()
    }

    fn draw(
        &self,
        doc: &Document,
        graph: &Graph,
        object: &[u32],
        seeds: &[(u32, Side)],
        path: &str,
    ) {
        const SIZE: u32 = 700;
        let scale = 0.45 * self.radius;
        let mut image = image::RgbImage::from_pixel(SIZE * 3, SIZE, image::Rgb([255, 255, 255]));
        let mut put = |view: u32, (u, v): (f32, f32), color| {
            let x = ((u / scale * 0.5 + 0.5) * SIZE as f32) as i64;
            let y = ((v / scale * 0.5 + 0.5) * SIZE as f32) as i64;
            if (0..SIZE as i64).contains(&x) && (0..SIZE as i64).contains(&y) {
                image.put_pixel(view * SIZE + x as u32, y as u32, color);
            }
        };
        for pass in [false, true] {
            for (i, &p) in self.positions.iter().enumerate() {
                if bit(object, i) != pass || graph.neighbours(i).is_empty() {
                    continue;
                }
                let color = if pass {
                    image::Rgb([220, 0, 0])
                } else {
                    let gray = sh_dc_to_rgb(doc.splats().sh_dc[i]).dot(Vec3::splat(1.0 / 3.0));
                    let g = (gray.clamp(0.0, 1.0) * 200.0 + 40.0) as u8;
                    image::Rgb([g, g, g])
                };
                let (a, b) = self.plan(p);
                let h = -self.height(p) + 0.25 * scale;
                put(0, (a, b), color);
                put(1, (a, h), color);
                put(2, (b, h), color);
            }
        }
        for &(i, side) in seeds {
            let color = match side {
                Side::Object => image::Rgb([0, 160, 0]),
                Side::Surroundings => image::Rgb([0, 80, 255]),
            };
            put(0, self.plan(self.positions[i as usize]), color);
        }
        image.save(path).expect("write image");
        println!("drew {path}");
    }
}

/// The normal of the plane most of the points near `center` lie in: the
/// direction they spread least in.
fn floor_normal(points: &[Vec3], center: Vec3) -> Vec3 {
    let mut cov = Mat3::ZERO;
    let step = (points.len() / 100_000).max(1);
    for &p in points.iter().step_by(step) {
        let d = p - center;
        cov += Mat3::from_cols(d * d.x, d * d.y, d * d.z);
    }
    // Power iteration on (trace - cov) finds cov's smallest axis.
    let trace = cov.x_axis.x + cov.y_axis.y + cov.z_axis.z;
    let shifted = Mat3::from_diagonal(Vec3::splat(trace)) - cov;
    let mut v = Vec3::new(0.3, 0.9, 0.2).normalize();
    for _ in 0..100 {
        v = (shifted * v).normalize();
    }
    v
}
