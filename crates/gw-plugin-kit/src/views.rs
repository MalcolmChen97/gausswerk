//! Where a refine's training views look from ([`gw_plugin_api::RefineRequest`]):
//! all around what's trained ([`cameras_around`]), and closer in
//! ([`cameras_closer`], keeping out of a [`Surface`] that stands in for
//! what's trained: a mesh, or splats' centers).
//!
//! Views from one distance let training sink the splats into the surface
//! to narrow their silhouette (soft edges stacked along grazing lines of
//! sight widen it), which then looks shrunk from closer; views from closer
//! too hold them out. (Pinning splats to the surface stops the sinking, but
//! then nothing narrows the silhouette, and training gains next to nothing.)

use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::kdtree::{KdTree, Nearest};
use gw_plugin_api::gw_core::mesh::MeshScene;
use gw_plugin_api::gw_core::sampling::GOLDEN_ANGLE;
use gw_plugin_api::gw_core::views::ViewCamera;

/// How long a refine trains, on views how large. Its `Default` is what
/// Decimate and Splats from Mesh start at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefineSettings {
    /// Steps per layer, a fresh view each ([`view_counts`]).
    pub steps: usize,
    /// The views' largest size in pixels across: the far ones are made
    /// about two pixels a splat up to that.
    pub view_size: u32,
}

impl Default for RefineSettings {
    fn default() -> Self {
        Self {
            // Training still gains past this, but slowly for the time it
            // takes (Splats from Mesh's `refining_at_a_chosen_size` test
            // measures it).
            steps: 1000,
            // High, so that large budgets still get about two pixels a
            // splat: views are drawn as they're needed, so their size costs
            // time rather than memory, and splats smaller than a pixel train
            // poorly.
            view_size: 4096,
        }
    }
}

/// The most views a refine holds out of its training
/// ([`RefineRequest::cameras`](gw_plugin_api::RefineRequest::cameras)).
const HELD_OUT: usize = 32;

/// How many views a refine of `steps` steps has from all around
/// ([`cameras_around`]) and from closer in ([`cameras_closer`]): enough
/// for a fresh view each step besides those held out, as a fixed set,
/// however large, is fitted better than views it doesn't have. As many
/// from closer in as from all around: with fewer, the splats still sink
/// into the surface for the far views (the module's docs).
pub fn view_counts(steps: usize) -> [usize; 2] {
    let half = (steps + HELD_OUT).div_ceil(2).max(4);
    [half, half]
}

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
/// A mesh's stand-in's points per square spacing.
const DENSITY: f32 = 4.0;
/// The most points a stand-in has, however large the surface.
const MAX_POINTS: usize = 200_000;
/// How far from a stand-in point the surface can be, in spacings. A mesh's
/// points are at random, so this is a likelihood: that a spot has none
/// within is e^(-π · COVER² · DENSITY), about e^-50.
const COVER: f32 = 2.0;
/// The share of a stand-in's points from points (splats' centers) whose
/// nearest neighbour is nearer than its cover reaches: the rest are where
/// the points are sparse, their gaps taken for open space.
const COVERED: f32 = 0.95;
/// Points measured for [`COVERED`].
const MEASURED: usize = 2_000;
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
            let phi = i as f32 * GOLDEN_ANGLE;
            let dir = up * h + (a * phi.cos() + b * phi.sin()) * ring;
            let camera_up = if dir.dot(up).abs() > 0.999 { a } else { up };
            ViewCamera::look_to(center + dir * distance, -dir, camera_up, FOV, size, size)
        })
        .collect()
}

/// How far [`cameras_closer`]'s cameras are from what they look at, for
/// far cameras like `far` ([`cameras_around`]'s, with pixels `pixel` wide
/// at the bounds' center): where their pixels are a `CLOSER`th of that.
/// `None` without far cameras.
pub fn close_distance(far: &[ViewCamera], pixel: f32) -> Option<f32> {
    let first = far.first()?;
    Some(first.height as f32 * pixel / CLOSER / (2.0 * (FOV * 0.5).tan()))
}

/// Up to `count` cameras closer in than `far` (made around `bounds`), each
/// `distance` ([`close_distance`]) from what it looks at on `surface`.
///
/// Each is a far camera moved in along one of its lines of sight, to that
/// distance from what the line meets first. The line between the far
/// camera and that is free of the surface, so the close one is outside
/// every part and sees what it looks at unblocked, however the parts stand
/// about each other. They're picked spread out over what they look at.
pub fn cameras_closer(
    surface: &Surface,
    bounds: (Vec3, Vec3),
    far: &[ViewCamera],
    count: usize,
    distance: f32,
) -> Vec<ViewCamera> {
    if far.is_empty() || count == 0 || distance.is_nan() || distance <= 0.0 {
        return Vec::new();
    }
    closer(surface, bounds, far, count, distance)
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

/// A surface as points about a spacing apart, for finding how far a line
/// of sight goes before it meets it: what [`cameras_closer`] keeps out of
/// and looks at.
pub struct Surface {
    points: Vec<Vec3>,
    tree: KdTree,
    spacing: f32,
}

impl Surface {
    /// The visible meshes of `scene` shown with transform `model` (`area`
    /// in all), fine enough for cameras `distance` from them
    /// ([`close_distance`]). `None` if there's no area.
    pub fn of_mesh(scene: &MeshScene, model: Mat4, area: f32, distance: f32) -> Option<Self> {
        if area.is_nan() || area <= 0.0 {
            return None;
        }
        let spacing = (distance / DETAIL).max((DENSITY * area / MAX_POINTS as f32).sqrt());
        Some(Self::new(surface_points(scene, model, spacing), spacing))
    }

    /// What `points` lie on (splats' centers), for cameras `distance` from
    /// it: up to `MAX_POINTS` of them, spread over all, their gaps up to the
    /// `COVERED` share of their nearest neighbours' distances taken for
    /// surface. `None` without points.
    pub fn of_points(points: &[Vec3], distance: f32) -> Option<Self> {
        if points.is_empty() {
            return None;
        }
        // Every so many, from a place of its own in each run.
        let every = points.len().div_ceil(MAX_POINTS);
        let kept: Vec<Vec3> = (0..points.len().div_ceil(every))
            .filter_map(|k| {
                let skip = (random(k as u32, 1)[0] * every as f32) as usize;
                points.get(k * every + skip.min(every - 1))
            })
            .copied()
            .collect();
        let mut surface = Self::new(kept, 0.0);
        let measured = surface.points.len().min(MEASURED);
        let mut gaps: Vec<f32> = (0..measured)
            .filter_map(|k| {
                let i = k * surface.points.len() / measured;
                let mut near = Nearest::<1>::default();
                surface.tree.nearest(surface.points[i], i as u32, &mut near);
                let j = near.ids().next()?;
                Some(surface.points[j as usize].distance(surface.points[i]))
            })
            .collect();
        gaps.sort_by(f32::total_cmp);
        let at = ((gaps.len() as f32 * COVERED) as usize).min(gaps.len().saturating_sub(1));
        let gap = gaps.get(at).copied().unwrap_or(0.0);
        surface.spacing = (gap / COVER).max(distance / DETAIL);
        Some(surface)
    }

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

/// [`cameras_closer`], with cameras to move in.
fn closer(
    surface: &Surface,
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
    let z = gw_core::sampling::mix(u64::from(a) << 32 | u64::from(b));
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
            for p in gw_core::bounds::box_corners(lo, hi) {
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
            positions.extend(gw_core::bounds::box_corners(lo, hi).map(|c| c.to_array()));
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

    /// A block in a ring of pillars, under a lid: lines of sight between
    /// the pillars and under the lid, and pieces in the way of most of
    /// them.
    fn pillars() -> Vec<(Vec3, Vec3)> {
        let mut parts = vec![
            (Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 1.0, 0.5)),
            (Vec3::new(-1.6, 1.6, -1.6), Vec3::new(1.6, 1.9, 1.6)),
        ];
        for k in 0..8 {
            let a = k as f32 * std::f32::consts::TAU / 8.0;
            let c = Vec3::new(a.cos(), 0.0, a.sin()) * 1.2;
            parts.push((c - Vec3::new(0.1, 0.0, 0.1), c + Vec3::new(0.1, 1.6, 0.1)));
        }
        parts
    }

    #[test]
    fn close_cameras_see_what_they_look_at_from_outside_every_part() {
        let parts = pillars();
        let scene = boxes(&parts);
        let area = surface_area(&scene, Mat4::IDENTITY);
        let bounds = scene.bounds(Mat4::IDENTITY).expect("bounds");
        let pixel = 0.01;
        let far = cameras_around(bounds.0, bounds.1, Vec3::Y, 32, pixel, 4096);
        let distance = close_distance(&far, pixel).expect("far cameras");
        let surface = Surface::of_mesh(&scene, Mat4::IDENTITY, area, distance).expect("area");
        let close = cameras_closer(&surface, bounds, &far, 32, distance);
        check_close(&parts, &close, distance);
    }

    /// As from a mesh, from splats' centers: unevenly spread (denser on
    /// the block than on the pillars and lid, as a capture's are where
    /// it's seen most), and more than a stand-in holds, so it keeps some.
    #[test]
    fn close_cameras_keep_out_of_points_as_of_a_mesh() {
        let parts = pillars();
        let scene = boxes(&parts);
        let bounds = scene.bounds(Mat4::IDENTITY).expect("bounds");
        let block = parts[0];
        let mut centers = surface_points(&scene, Mat4::IDENTITY, 0.004);
        centers.retain(|&p| gap(p, block) < 1e-4 || random(p.x.to_bits(), p.z.to_bits())[0] < 0.3);
        assert!(centers.len() > MAX_POINTS, "{}", centers.len());
        let pixel = 0.01;
        let far = cameras_around(bounds.0, bounds.1, Vec3::Y, 32, pixel, 4096);
        let distance = close_distance(&far, pixel).expect("far cameras");
        let surface = Surface::of_points(&centers, distance).expect("points");
        assert!(surface.points.len() <= MAX_POINTS);
        let close = cameras_closer(&surface, bounds, &far, 32, distance);
        check_close(&parts, &close, distance);
    }

    /// Points further apart than the close views' detail (large splats)
    /// cover the gaps between them: a line of sight through a gap meets
    /// the surface, and one beside it doesn't. A few close together (small
    /// splats in a corner) don't make the rest's gaps open, nor do a few
    /// far from all (floaters) close everything.
    #[test]
    fn sparse_points_cover_their_gaps() {
        let step = 0.5;
        let mut points: Vec<Vec3> = (0..20)
            .flat_map(|x| (0..20).map(move |z| Vec3::new(x as f32, 0.0, z as f32) * step))
            .collect();
        points.extend((0..10).map(|k| Vec3::new(0.001 * k as f32, 0.0, 0.0)));
        points.extend((0..5).map(|k| Vec3::new(100.0 * k as f32, 50.0, 0.0)));
        let distance = 1.0;
        let surface = Surface::of_points(&points, distance).expect("points");
        let cover = surface.spacing * COVER;
        assert!(
            cover >= step && cover < 2.0 * step,
            "{cover} for points {step} apart"
        );
        // Down through the middle of a square of four points, and beside
        // the grid.
        let between = Vec3::new(5.25, 3.0, 5.25);
        assert!(surface.hit(between, Vec3::NEG_Y, 6.0).is_some());
        let beside = Vec3::new(-3.0, 3.0, 5.25);
        assert!(surface.hit(beside, Vec3::NEG_Y, 6.0).is_none());
    }

    /// That `close` are 32 cameras `distance` from what they look at on
    /// `parts`, outside each and with none in the way, looking at places
    /// spread out.
    fn check_close(parts: &[(Vec3, Vec3)], close: &[ViewCamera], distance: f32) {
        assert_eq!(close.len(), 32);
        let mut looked_at = Vec::new();
        for camera in close {
            let world = camera.view.inverse();
            let eye = world.w_axis.truncate();
            let ahead = -world.z_axis.truncate();
            let target = eye + ahead * distance;
            for &part in parts {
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
