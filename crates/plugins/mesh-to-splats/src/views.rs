//! Where the training views look from: all around what's baked, and
//! closer in.
//!
//! Views from one distance teach the splats to look right from there
//! alone. Their soft edges, stacked along grazing lines of sight, make the
//! silhouette a couple of the views' pixels too wide, and the training's
//! way of narrowing it is to sink the splats into the surface: from closer,
//! where a pixel is smaller, they then look shrunk. Views from closer show
//! the mesh's own silhouette at a finer scale and hold the splats out, so
//! that they look right from both. (Keeping the splats from moving off the
//! surface, wholly or in part, stops the sinking too, but then nothing
//! narrows the silhouette from any distance, and the training gains next
//! to nothing.)

use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::kdtree::{KdTree, Nearest};
use gw_plugin_api::gw_core::mesh::MeshScene;
use gw_plugin_api::gw_core::views::ViewCamera;

/// Each view's field of view, top to bottom (40°).
const FOV: f32 = 0.698;
/// The lowest view, below the horizon: things are mostly seen from above
/// and from the side, so views from underneath would spend the training on
/// what's rarely seen (and, on the ground, what's never seen).
const LOWEST: f32 = -30.0;
/// The views' smallest size, in pixels across.
const MIN_SIZE: u32 = 64;

/// How many times smaller the close views' pixels are, at what each looks
/// at, than the far ones' at the bounds' center: about as close as a
/// viewport close-up.
const CLOSER: f32 = 3.0;
/// The surface stand-in's spacing, as a part of the close views' distance:
/// finer finds narrower gaps between parts to look through.
const DETAIL: f32 = 16.0;
/// The stand-in's points per square spacing.
const DENSITY: f32 = 4.0;
/// The most points the stand-in has, however large the surface.
const MAX_POINTS: f32 = 200_000.0;
/// How far from a stand-in point the surface can be, in spacings. The
/// points are at random, so this is a likelihood: that a spot has none
/// within is e^(-π · COVER² · DENSITY), about e^-50.
const COVER: f32 = 2.0;
/// Close cameras keep at least this part of their distance from every
/// surface: one right beside the camera would fill the view.
const CLEARANCE: f32 = 0.25;
/// The most lines of sight a far camera is tried along for close views,
/// across and down.
const RAYS: u32 = 6;
/// Lines of sight tried for each close view wanted, to pick spread out
/// ones from: with as many far cameras as close views, the most `RAYS`
/// gives take several times as long, on the thread the panel runs on, for
/// picks spread little better.
const TRIED: usize = 16;

/// `count` square cameras around the box `lo`..`hi`, each seeing all of it,
/// spread evenly over the directions from 30° below the horizon (`up`
/// being up) to straight above. Each is as many pixels across as makes a
/// pixel `pixel` wide at the box's center, up to `max_size`.
pub fn cameras_around(
    lo: Vec3,
    hi: Vec3,
    up: Vec3,
    count: usize,
    pixel: f32,
    max_size: u32,
) -> Vec<ViewCamera> {
    let center = (lo + hi) * 0.5;
    let radius = ((hi - lo).length() * 0.5).max(1e-6);
    let distance = radius / (FOV * 0.5).sin();
    let across = 2.0 * distance * (FOV * 0.5).tan();
    let size = ((across / pixel.max(1e-9)).ceil() as u32).clamp(MIN_SIZE, max_size.max(MIN_SIZE));
    let up = up.normalize_or(Vec3::Y);
    let (a, b) = up.any_orthonormal_pair();
    let lowest = LOWEST.to_radians().sin();
    (0..count)
        .map(|i| {
            // A Fibonacci spiral over the band of heights: even spacing.
            let h = 1.0 + (lowest - 1.0) * (i as f32 + 0.5) / count as f32;
            let ring = (1.0 - h * h).max(0.0).sqrt();
            let phi = i as f32 * 2.399_963;
            let dir = up * h + (a * phi.cos() + b * phi.sin()) * ring;
            let camera_up = if dir.dot(up).abs() > 0.999 { a } else { up };
            ViewCamera::look_to(center + dir * distance, -dir, camera_up, FOV, size, size)
        })
        .collect()
}

/// Up to `count` cameras closer in than `far` (`cameras_around`'s, made
/// around `bounds` with pixels `pixel` wide at its center), for the visible
/// meshes of `scene` shown with transform `model`, `area` in all.
///
/// Each is a far camera moved in along one of its lines of sight, to where
/// its pixels are a `CLOSER`th of `pixel` at what the line meets first. The
/// line between the far camera and that is free of the mesh, so the close
/// one is outside every part and sees what it looks at unblocked, however
/// the parts stand about each other. They're picked spread out over what
/// they look at.
pub fn cameras_closer(
    scene: &MeshScene,
    model: Mat4,
    area: f32,
    bounds: (Vec3, Vec3),
    far: &[ViewCamera],
    count: usize,
    pixel: f32,
) -> Vec<ViewCamera> {
    let Some(first) = far.first() else {
        return Vec::new();
    };
    if count == 0 || area.is_nan() || area <= 0.0 {
        return Vec::new();
    }
    let distance = first.height as f32 * pixel / CLOSER / (2.0 * (FOV * 0.5).tan());
    let spacing = (distance / DETAIL).max((DENSITY * area / MAX_POINTS).sqrt());
    let surface = StandIn::new(surface_points(scene, model, spacing), spacing);
    closer(&surface, bounds, far, count, distance)
}

/// Points at random on the visible meshes of `scene` shown with transform
/// `model`, `DENSITY` to a square `spacing`: one pass over the triangles,
/// where the bake's evenly spaced samples (`bake::place`) take seconds to
/// eliminate down on millions of small triangles.
fn surface_points(scene: &MeshScene, model: Mat4, spacing: f32) -> Vec<Vec3> {
    let density = DENSITY / (spacing * spacing);
    let mut points = Vec::new();
    let mut n = 0u32;
    for (node, r) in scene.nodes.iter().zip(scene.resolve()) {
        let Some(mesh) = node.mesh.as_ref().filter(|_| r.visible) else {
            continue;
        };
        let m = model * r.matrix;
        for p in &mesh.primitives {
            for t in p.indices.as_chunks::<3>().0 {
                let [a, b, c] = t.map(|i| m.transform_point3(Vec3::from(p.positions[i as usize])));
                let (ab, ac) = (b - a, c - a);
                n = n.wrapping_add(1);
                // As many as the area holds, on average.
                let count = 0.5 * ab.cross(ac).length() * density + random(n, 0)[0];
                for k in 1..=count as u32 {
                    let [mut u, mut v] = random(n, k);
                    if u + v > 1.0 {
                        (u, v) = (1.0 - u, 1.0 - v);
                    }
                    points.push(a + ab * u + ac * v);
                }
            }
        }
    }
    points
}

/// The surface as points about `spacing` apart, for finding how far a line
/// of sight goes before it meets it.
struct StandIn {
    points: Vec<Vec3>,
    tree: KdTree,
    spacing: f32,
}

impl StandIn {
    fn new(points: Vec<Vec3>, spacing: f32) -> Self {
        let ids = (0u32..).zip(&points).map(|(i, &p)| (p, i)).collect();
        Self {
            tree: KdTree::new(ids),
            points,
            spacing,
        }
    }

    /// How far `q` is from the nearest sample: at most `COVER` spacings
    /// more than it is from the surface.
    fn distance(&self, q: Vec3) -> f32 {
        let mut near = Nearest::<1>::default();
        self.tree.nearest(q, u32::MAX, &mut near);
        near.ids()
            .next()
            .map_or(f32::INFINITY, |i| self.points[i as usize].distance(q))
    }

    /// How far the line of sight from `from` along unit `dir` goes before
    /// it's within half a spacing of where the surface may be, if that's
    /// before `max`. Each step is as long as the surface is sure to be away
    /// (sphere tracing), which is at least half a spacing.
    fn hit(&self, from: Vec3, dir: Vec3, max: f32) -> Option<f32> {
        let cover = COVER * self.spacing;
        let mut t = 0.0;
        while t < max {
            let d = self.distance(from + dir * t);
            if d < cover + 0.5 * self.spacing {
                return Some(t);
            }
            t += d - cover;
        }
        None
    }
}

/// [`cameras_closer`] on `surface`, each camera `distance` from what it
/// looks at.
fn closer(
    surface: &StandIn,
    (lo, hi): (Vec3, Vec3),
    far: &[ViewCamera],
    count: usize,
    distance: f32,
) -> Vec<ViewCamera> {
    let center = (lo + hi) * 0.5;
    let radius = (hi - lo).length() * 0.5;
    let clearance = COVER * surface.spacing + CLEARANCE * distance;
    let tan = (FOV * 0.5).tan();
    let rays = ((TRIED * count) as f32 / far.len() as f32)
        .sqrt()
        .ceil()
        .clamp(2.0, RAYS as f32) as u32;
    // Each camera found, and the point it looks at.
    let mut found: Vec<(Vec3, ViewCamera)> = Vec::new();
    for (c, camera) in (0u32..).zip(far) {
        let world = camera.view.inverse();
        let eye = world.w_axis.truncate();
        let right = world.x_axis.truncate();
        let up = world.y_axis.truncate();
        let ahead = -world.z_axis.truncate();
        let aspect = camera.width as f32 / camera.height.max(1) as f32;
        // Past the bounds, nothing is met.
        let max = eye.distance(center) + radius;
        for k in 0..rays * rays {
            // Stratified: a line in each cell of a grid over the view.
            let [ju, jv] = random(c, k);
            let u = ((k % rays) as f32 + ju) / rays as f32 * 2.0 - 1.0;
            let v = ((k / rays) as f32 + jv) / rays as f32 * 2.0 - 1.0;
            let dir = (ahead + right * (u * tan * aspect) + up * (v * tan)).normalize();
            let Some(t) = surface.hit(eye, dir, max).filter(|&t| t > distance) else {
                continue;
            };
            let target = eye + dir * t;
            let at = target - dir * distance;
            if surface.distance(at) < clearance {
                continue;
            }
            let close = ViewCamera::look_to(at, dir, up, FOV, camera.width, camera.height);
            found.push((target, close));
        }
    }
    let targets: Vec<Vec3> = found.iter().map(|&(t, _)| t).collect();
    spread(&targets, count)
        .into_iter()
        .map(|i| found[i].1)
        .collect()
}

/// Up to `count` of `points`, each in turn the furthest from those picked
/// before (farthest-point sampling), by index.
fn spread(points: &[Vec3], count: usize) -> Vec<usize> {
    let mut picked = Vec::new();
    let mut nearest = vec![f32::INFINITY; points.len()];
    let mut next = 0;
    while picked.len() < count.min(points.len()) {
        picked.push(next);
        for (n, p) in nearest.iter_mut().zip(points) {
            *n = n.min(p.distance_squared(points[next]));
        }
        // Ties (and the furthest being one picked, at 0) go to the first.
        let (i, &far) = nearest
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(&a.0)))
            .expect("points");
        if far <= 0.0 {
            break;
        }
        next = i;
    }
    picked
}

/// Two numbers in 0..1 for `a` and `b`, the same every time.
fn random(a: u32, b: u32) -> [f32; 2] {
    // SplitMix64's finalizer: every bit of the input moves every bit out.
    let mut z = (u64::from(a) << 32 | u64::from(b)).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    let unit = |bits: u64| (bits & 0xff_ffff) as f32 / (1u32 << 24) as f32;
    [unit(z), unit(z >> 32)]
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gw_plugin_api::gw_core::bake::surface_area;
    use gw_plugin_api::gw_core::mesh::{Material, Mesh, Primitive};

    use super::*;

    #[test]
    fn every_camera_sees_the_whole_box() {
        let (lo, hi) = (Vec3::new(-1.0, 0.0, -2.0), Vec3::new(3.0, 1.0, 0.5));
        let cameras = cameras_around(lo, hi, Vec3::Y, 20, 0.01, 512);
        assert_eq!(cameras.len(), 20);
        for camera in &cameras {
            assert_eq!([camera.width, camera.height], [512, 512]);
            for corner in 0..8 {
                let pick = |bit: usize, l: f32, h: f32| if corner & bit == 0 { l } else { h };
                let p = Vec3::new(
                    pick(1, lo.x, hi.x),
                    pick(2, lo.y, hi.y),
                    pick(4, lo.z, hi.z),
                );
                let clip = camera.proj * camera.view * p.extend(1.0);
                let ndc = clip.truncate() / clip.w;
                assert!(ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0, "{ndc}");
            }
        }
    }

    /// Closed boxes, `lo`..`hi` each, as one primitive.
    fn boxes(boxes: &[(Vec3, Vec3)]) -> MeshScene {
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        for &(lo, hi) in boxes {
            let first = positions.len() as u32;
            for corner in 0..8 {
                let pick = |bit: usize, l: f32, h: f32| if corner & bit == 0 { l } else { h };
                positions.push([
                    pick(1, lo.x, hi.x),
                    pick(2, lo.y, hi.y),
                    pick(4, lo.z, hi.z),
                ]);
            }
            // Two triangles a face, by corner bits: x = 1, y = 2, z = 4.
            for face in [
                [0, 2, 6, 4],
                [1, 5, 7, 3],
                [0, 4, 5, 1],
                [2, 3, 7, 6],
                [0, 1, 3, 2],
                [4, 6, 7, 5],
            ] {
                indices.extend(
                    [face[0], face[1], face[2], face[0], face[2], face[3]].map(|i| first + i),
                );
            }
        }
        let p = Primitive::new(positions, None, indices, Arc::new(Material::default()));
        MeshScene::single(Mesh::new("boxes", vec![p]))
    }

    /// How far from `from` along `dir` the ray enters box `lo`..`hi`, if it
    /// does (0 from inside it).
    fn entry(from: Vec3, dir: Vec3, (lo, hi): (Vec3, Vec3)) -> Option<f32> {
        let a = (lo - from) / dir;
        let b = (hi - from) / dir;
        let near = a.min(b).max_element().max(0.0);
        let far = a.max(b).min_element();
        (near <= far).then_some(near)
    }

    /// How far `p` is from box `lo`..`hi` (0 inside it).
    fn gap(p: Vec3, (lo, hi): (Vec3, Vec3)) -> f32 {
        (lo - p).max(p - hi).max(Vec3::ZERO).length()
    }

    #[test]
    fn close_cameras_see_what_they_look_at_from_outside_every_part() {
        // A block in a ring of pillars, under a lid on four legs: lines of
        // sight between the pillars and under the lid, and pieces in the way
        // of most of them.
        let mut parts = vec![
            (Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 1.0, 0.5)),
            (Vec3::new(-1.6, 1.6, -1.6), Vec3::new(1.6, 1.9, 1.6)),
        ];
        for k in 0..8 {
            let a = k as f32 * std::f32::consts::TAU / 8.0;
            let c = Vec3::new(a.cos(), 0.0, a.sin()) * 1.2;
            parts.push((c - Vec3::new(0.1, 0.0, 0.1), c + Vec3::new(0.1, 1.6, 0.1)));
        }
        let scene = boxes(&parts);
        let area = surface_area(&scene, Mat4::IDENTITY);
        let bounds = scene.bounds(Mat4::IDENTITY).expect("bounds");
        let pixel = 0.01;
        let far = cameras_around(bounds.0, bounds.1, Vec3::Y, 32, pixel, 4096);
        let close = cameras_closer(&scene, Mat4::IDENTITY, area, bounds, &far, 32, pixel);
        assert_eq!(close.len(), 32);
        let distance = far[0].height as f32 * pixel / CLOSER / (2.0 * (FOV * 0.5).tan());
        let mut looked_at = Vec::new();
        for camera in &close {
            let world = camera.view.inverse();
            let eye = world.w_axis.truncate();
            let ahead = -world.z_axis.truncate();
            let target = eye + ahead * distance;
            for &part in &parts {
                assert!(
                    gap(eye, part) > CLEARANCE * distance,
                    "{eye} is too near {part:?}"
                );
                // Lines grazing a part may pass beside it: the stand-in
                // doesn't tell them apart from ones meeting it.
                let met = entry(eye, ahead, part).unwrap_or(f32::INFINITY);
                assert!(met > 0.8 * distance, "{eye}: {part:?} is in the way");
            }
            let near = parts
                .iter()
                .map(|&b| gap(target, b))
                .fold(f32::INFINITY, f32::min);
            assert!(near < 0.2 * distance, "{eye} looks at nothing near");
            looked_at.push(target);
        }
        // Spread out: no two look at the same place.
        for (i, a) in looked_at.iter().enumerate() {
            for b in &looked_at[i + 1..] {
                assert!(a.distance(*b) > 0.1 * distance, "{a} and {b}");
            }
        }
    }

    #[test]
    fn spread_picks_the_furthest_each_time() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::X * 10.0, Vec3::X * 5.0];
        assert_eq!(spread(&points, 3), vec![0, 2, 3]);
        assert_eq!(spread(&points, 9), vec![0, 2, 3, 1]);
        assert_eq!(spread(&[Vec3::ONE; 3], 2), vec![0]);
    }
}
