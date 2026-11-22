//! What a capture's views add to meshing. Each view's map of the splats' surface
//! depth ([`ViewMaps`]) says where the surface is, seen from where, and that
//! the space between the camera and it is empty:
//!
//! - **Free space** (the whole lattice, coarse): rays from a view's camera to
//!   just before the surface it saw cross empty space. Opaque samples several
//!   views saw through, with hardly a surface seen around them, are floaters
//!   and are carved. The rays don't seed the flood fill that carves empty
//!   space: through gaps the gap closing shuts, such as around a house's
//!   windows, they saw the rooms, and the flood got in (an inner shell where
//!   the user had closed the house off). Stopping them at opaque samples
//!   didn't help: they came in through the gaps, not through the splats.
//! - **TSDF** (per tile): the samples in a thin tube around each ray, from
//!   the truncation distance in front of its surface to a cell behind it,
//!   get their signed distance to the surface's plane (positive in front;
//!   the normal from the map's neighbouring pixels), averaged over the views
//!   (Curless & Levoy 1996, "A volumetric method for building complex models
//!   from range images"). Where enough views saw a sample, that replaces the
//!   opacity field in front of the surface (behind it, it only adds), so the
//!   surface lies where the views see it rather than around the outermost
//!   splats.
//!
//! Distances are square to the surface, not along the ray: a ray meeting a
//! lawn at 10° passes a cell above it 6 cells before reaching it, and taken
//! along the ray, that cell would count as 6 cells in front, empty.
//!
//! Only views' *surface* pixels count (`ViewDepth::solid`): where the splats
//! are thin or missing, a view says nothing, so holes in the splats don't
//! let rays carve through walls.
//!
//! There, a view's depth prior can speak instead (stage 4; `ViewMap::prior`,
//! refit to the splats' depth): its surface makes coarse samples solid so
//! empty space doesn't leak through, and it adds to the TSDF at a lower weight where the splats' views saw
//! little. Only near splat mass ([`MassGate`]): priors still show what the
//! user deleted, and they should fill holes, not make new geometry.
//!
//! A view's normal prior (stage 5; `ViewMap::normals`) weighs its rays down
//! where it sees them grazing, and sharpens the finished surface
//! ([`sharpen`]): vertices go where the planes the views see meet, which
//! brings back the edges the blur and the smoothing round off.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use glam::{DQuat, DVec2, DVec3, Mat4, Vec3};

use super::field::Grid;
use gw_core::capture::depth::{MIN_FACING, PriorPixel, ViewMap, ViewMaps};
use gw_core::progress::{Cancelled, Span};
use rayon::prelude::*;

/// Rays per view for free space, evenly picked from its surface pixels.
const CARVE_RAYS: usize = 4096;
/// Opaque coarse samples at least this many rays crossed, more than
/// [`FLOATER_RATIO`] × the surfaces seen in and around them, are floaters.
const FLOATER_THROUGH: u32 = 3;
const FLOATER_RATIO: u32 = 4;
/// How deep (cells, square to the surface) a TSDF ray reaches behind its
/// surface. Enough that a sheet seen from one side (a lawn) is solid under
/// its surface, not just at it; little enough not to reach past the back
/// of thin bars, which the views from behind then couldn't carve clean
/// (with the truncation behind as well, a railing's bars grew from 0.10
/// to 0.12 radius and moved by up to a cell).
const BEHIND: f32 = 1.0;
/// Pixels to either side a surface normal is taken across, at most and
/// at least: as many as make a lattice cell, within these.
const NORMAL_SPAN: std::ops::RangeInclusive<i32> = 2..=8;
/// The TSDF's truncation distance, in cells.
pub(super) const TRUNCATION: f32 = 3.0;
/// TSDF weight (about views × 2 steps per sample) at which it replaces
/// the opacity field entirely.
const FULL_WEIGHT: f32 = 4.0;
/// A prior's weight in the TSDF's distance where the splats' views saw a
/// little too, against theirs of 1.
const PRIOR_WEIGHT: f32 = 0.3;
/// Coarse samples with prior surface from this many views are solid.
const PRIOR_SOLID_VIEWS: u32 = 2;
/// Coarse opacity that counts as splat mass ([`near_mass`]). At 0.01 the
/// faint splats left past where a layer was cropped let priors grow
/// slabs there.
const MASS: f32 = 0.05;

/// A view placed in the world.
struct Placed<'a> {
    map: &'a ViewMap,
    world_from_layer: Mat4,
    layer_from_world: Mat4,
    /// Camera to layer space.
    rotation: DQuat,
    translation: DVec3,
    /// The camera's center in the world.
    center: Vec3,
}

impl<'a> Placed<'a> {
    fn new(map: &'a ViewMap, world_from_layer: Mat4) -> Self {
        let rotation = map.pose.rotation.inverse();
        Self {
            map,
            world_from_layer,
            layer_from_world: world_from_layer.inverse(),
            rotation,
            translation: map.pose.translation,
            center: world_from_layer.transform_point3(map.pose.center().as_vec3()),
        }
    }

    /// The world position of the surface pixel `(x, y)` shows, if any.
    fn surface(&self, x: u32, y: u32) -> Option<Vec3> {
        let z = self.map.depth[(y * self.map.lens.width + x) as usize];
        if !z.is_finite() {
            return None;
        }
        self.point(x, y, z)
    }

    /// The world position at camera z `z` on pixel `(x, y)`'s ray.
    fn point(&self, x: u32, y: u32, z: f32) -> Option<Vec3> {
        let ray = self.map.ray(x, y)?;
        let layer = self.rotation * (ray * z as f64 - self.translation);
        Some(self.world_from_layer.transform_point3(layer.as_vec3()))
    }

    /// A camera space direction in the world, unit length.
    fn to_world(&self, v: Vec3) -> Vec3 {
        let layer = self.rotation * v.as_dvec3();
        self.world_from_layer
            .transform_vector3(layer.as_vec3())
            .normalize_or_zero()
    }

    /// The world position of a prior pixel's surface.
    fn prior_point(&self, p: &PriorPixel) -> Option<Vec3> {
        let w = self.map.lens.width;
        self.point(p.index % w, p.index / w, p.depth)
    }

    /// The prior pixels within the half-open pixel ranges `from..to`.
    fn prior_in(&self, from: [u32; 2], to: [u32; 2]) -> impl Iterator<Item = &PriorPixel> {
        let w = self.map.lens.width;
        let prior = &self.map.prior;
        (from[1]..to[1]).flat_map(move |y| {
            // Sorted by index, so a row's run is found by bisection.
            let (a, b) = (y * w + from[0], y * w + to[0]);
            let start = prior.partition_point(|p| p.index < a);
            let end = prior.partition_point(|p| p.index < b);
            &prior[start..end]
        })
    }

    /// The unit normal, turned to the camera, of the surface `p` that the
    /// ray `dir` through pixel `(x, y)` shows: across the surface points
    /// about a lattice `cell` to either side along each axis ([`NORMAL_SPAN`]
    /// pixels; fewer, or one side, at the map's and the surface's edges),
    /// so noise such as grass hardly tilts it, even close to the camera
    /// where pixels are much smaller than a cell. `None` without a
    /// neighbour along an axis, and where the ray grazes the surface (|cos|
    /// < [`MIN_FACING`]): there, a little error in the normal is a lot of
    /// error in the distance to it.
    fn normal(&self, x: u32, y: u32, p: Vec3, dir: Vec3, cell: f32) -> Option<Vec3> {
        let lens = &self.map.lens;
        let pixel = (p - self.center).length() / lens.focal.x as f32;
        let reach = ((cell / pixel).round() as i32).clamp(*NORMAL_SPAN.start(), *NORMAL_SPAN.end());
        let at = |dx: i32, dy: i32| -> Option<Vec3> {
            let (ax, ay) = (x.checked_add_signed(dx)?, y.checked_add_signed(dy)?);
            (ax < lens.width && ay < lens.height).then_some(())?;
            self.surface(ax, ay)
        };
        // The widest span through (x, y) along an axis with surface all the
        // way across.
        let span = |ax: i32, ay: i32| -> Option<Vec3> {
            let mut out = None;
            for r in 1..=reach {
                match (at(-r * ax, -r * ay), at(r * ax, r * ay)) {
                    (Some(a), Some(b)) => out = Some(b - a),
                    _ => break,
                }
            }
            out.or_else(|| at(ax, ay).map(|b| b - p))
                .or_else(|| at(-ax, -ay).map(|a| p - a))
        };
        let n = span(1, 0)?.cross(span(0, 1)?).normalize_or_zero();
        let n = if n.dot(dir) > 0.0 { -n } else { n };
        (-n.dot(dir) >= MIN_FACING).then_some(n)
    }

    /// The pixels whose surface may lie in the world box `lo..hi`: the box's
    /// corners' pixels' bounds (the whole image if a corner can't be
    /// projected), as half-open ranges.
    fn pixels_of_box(&self, lo: Vec3, hi: Vec3) -> Option<([u32; 2], [u32; 2])> {
        let lens = &self.map.lens;
        let all = ([0, 0], [lens.width, lens.height]);
        let (mut a, mut b) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
        let mut behind = 0;
        for k in 0..8 {
            let corner = Vec3::new(
                if k & 1 == 0 { lo.x } else { hi.x },
                if k & 2 == 0 { lo.y } else { hi.y },
                if k & 4 == 0 { lo.z } else { hi.z },
            );
            let layer = self.layer_from_world.transform_point3(corner).as_dvec3();
            let camera = self.map.pose.to_camera(layer);
            if camera.z <= 1e-6 {
                behind += 1;
                continue;
            }
            match lens.project(camera) {
                Some(p) => {
                    a = a.min(p);
                    b = b.max(p);
                }
                None => return Some(all),
            }
        }
        if behind == 8 {
            return None;
        }
        if behind > 0 {
            return Some(all);
        }
        let clamp = |v: f64, n: u32| v.clamp(0.0, n as f64) as u32;
        let x = [
            clamp(a.x.floor(), lens.width),
            clamp(b.x.ceil(), lens.width),
        ];
        let y = [
            clamp(a.y.floor(), lens.height),
            clamp(b.y.ceil(), lens.height),
        ];
        (x[0] < x[1] && y[0] < y[1]).then_some(([x[0], y[0]], [x[1], y[1]]))
    }
}

fn placed(maps: &ViewMaps) -> Vec<Placed<'_>> {
    maps.views
        .iter()
        .map(|m| Placed::new(m, maps.world_from_layer))
        .collect()
}

/// Where depth priors may add surface: near splat mass on a coarse
/// lattice, inside it.
#[derive(Clone, Copy)]
pub(super) struct MassGate<'a> {
    pub grid: &'a Grid,
    /// Per sample of `grid` ([`near_mass`]).
    pub near: &'a [bool],
}

impl MassGate<'_> {
    pub fn allows(&self, p: Vec3) -> bool {
        sample_at(self.grid, p).is_some_and(|i| self.near[i])
    }
}

/// The samples of a coarse opacity `field` on `grid` with some splat mass
/// in or next to them (3 × 3 × 3).
pub(super) fn near_mass(grid: &Grid, field: &[f32]) -> Vec<bool> {
    let [nx, ny, nz] = grid.n;
    let mut near = vec![false; grid.len()];
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                if field[grid.index(x, y, z)] < MASS {
                    continue;
                }
                for dz in z.saturating_sub(1)..(z + 2).min(nz) {
                    for dy in y.saturating_sub(1)..(y + 2).min(ny) {
                        for dx in x.saturating_sub(1)..(x + 2).min(nx) {
                            near[grid.index(dx, dy, dz)] = true;
                        }
                    }
                }
            }
        }
    }
    near
}

/// What the views' rays say about a coarse lattice.
pub(super) struct FreeSpace {
    /// Per sample: an opaque floater the views saw through.
    pub floaters: Vec<bool>,
    /// Per sample: not opaque, but priors of several views show a surface
    /// there.
    pub prior_solid: Vec<bool>,
}

/// Casts up to [`CARVE_RAYS`] rays per view through `grid` (a coarse
/// lattice whose opacity field is `field`, of the lattice with cells `cell`
/// wide), each from the camera to the truncation (square to the surface,
/// and at least short of the coarse cell the surface is in) before the
/// surface it saw, and takes as many points of the views' priors' surfaces
/// that `gate` allows. Floaters are judged by the splats' views alone:
/// prior surfaces don't count as surfaces around them (a prior may miss
/// what the splats have).
pub(super) fn free_space(
    grid: &Grid,
    field: &[f32],
    level: f32,
    maps: &ViewMaps,
    cell: f32,
    gate: Option<MassGate>,
    progress: Span,
) -> Result<FreeSpace, Cancelled> {
    let truncation = (TRUNCATION * cell).max(1.5 * grid.cell);
    let counters = || -> Vec<AtomicU32> { (0..grid.len()).map(|_| AtomicU32::new(0)).collect() };
    let (through, hits) = (counters(), counters());
    // Only made if there are priors.
    let has_prior = gate.is_some() && maps.views.iter().any(|v| !v.prior.is_empty());
    let prior_counters = || if has_prior { counters() } else { Vec::new() };
    let (prior_hits, prior_views) = (prior_counters(), prior_counters());
    let mut views = placed(maps);
    let total = views.len().max(1);
    let done = AtomicUsize::new(0);
    views.par_iter_mut().try_for_each(|view| {
        let lens = &view.map.lens;
        let surface = view.map.solid_pixels();
        let stride = (surface / CARVE_RAYS).max(1);
        let mut k = 0;
        for y in 0..lens.height {
            for x in 0..lens.width {
                if !view.map.depth[(y * lens.width + x) as usize].is_finite() {
                    continue;
                }
                k += 1;
                if k % stride != 0 {
                    continue;
                }
                let Some(p) = view.surface(x, y) else {
                    continue;
                };
                let to = p - view.center;
                let dist = to.length();
                if let Some(i) = sample_at(grid, p) {
                    hits[i].fetch_add(1, Ordering::Relaxed);
                }
                // `truncation` from the surface, not along the ray: a ray
                // meeting it at a slant ends that much further back, or a
                // ray skimming a lawn would see through the samples it's in.
                let dir = to / dist;
                let Some(normal) = view.normal(x, y, p, dir, cell) else {
                    continue;
                };
                let margin = truncation / -normal.dot(dir);
                if dist <= margin {
                    continue;
                }
                let end = view.center + to * ((dist - margin) / dist);
                walk(grid, view.center, end, |i| {
                    through[i].fetch_add(1, Ordering::Relaxed);
                });
            }
        }
        if let Some(gate) = gate.filter(|_| has_prior) {
            let prior = &view.map.prior;
            let stride = (prior.len() / CARVE_RAYS).max(1);
            // The samples this view's prior shows a surface in, once each.
            let mut touched = Vec::new();
            for px in prior.iter().step_by(stride) {
                let Some(p) = view.prior_point(px) else {
                    continue;
                };
                if !gate.allows(p) {
                    continue;
                }
                if let Some(i) = sample_at(grid, p) {
                    prior_hits[i].fetch_add(1, Ordering::Relaxed);
                    touched.push(i as u32);
                }
            }
            touched.sort_unstable();
            touched.dedup();
            for i in touched {
                prior_views[i as usize].fetch_add(1, Ordering::Relaxed);
            }
        }
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress.set(d as f32 / total as f32)
    })?;

    let take =
        |c: Vec<AtomicU32>| -> Vec<u32> { c.into_iter().map(AtomicU32::into_inner).collect() };
    let (through, hits) = (take(through), take(hits));
    let (prior_hits, prior_views) = (take(prior_hits), take(prior_views));
    let [nx, ny, nz] = grid.n;
    let mut floaters = vec![false; grid.len()];
    let mut prior_solid = vec![false; grid.len()];
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                let i = grid.index(x, y, z);
                let crossed = through[i];
                if field[i] < level {
                    // Priors of several views seeing a surface here, and
                    // more of their rays than the splats' views' rays
                    // through it.
                    prior_solid[i] = has_prior
                        && prior_views[i] >= PRIOR_SOLID_VIEWS
                        && prior_hits[i] >= crossed;
                    continue;
                }
                if crossed < FLOATER_THROUGH {
                    continue;
                }
                let mut around = 0;
                for dz in z.saturating_sub(1)..(z + 2).min(nz) {
                    for dy in y.saturating_sub(1)..(y + 2).min(ny) {
                        for dx in x.saturating_sub(1)..(x + 2).min(nx) {
                            around += hits[grid.index(dx, dy, dz)];
                        }
                    }
                }
                floaters[i] = crossed > FLOATER_RATIO * around;
            }
        }
    }
    Ok(FreeSpace {
        floaters,
        prior_solid,
    })
}

/// The sample of `grid` nearest `p`, if inside.
fn sample_at(grid: &Grid, p: Vec3) -> Option<usize> {
    let u = ((p - grid.origin) / grid.cell).round();
    if (0..3).any(|a| u[a] < 0.0 || u[a] >= grid.n[a] as f32) {
        return None;
    }
    Some(grid.index(u.x as usize, u.y as usize, u.z as usize))
}

/// Calls `visit` with each sample of `grid` whose cell (the box around it,
/// a cell wide) the segment `a`–`b` crosses, once each, in order from `a`
/// (Amanatides & Woo 1987, "A fast voxel traversal algorithm").
fn walk(grid: &Grid, a: Vec3, b: Vec3, mut visit: impl FnMut(usize)) {
    // In cell units, with sample k's cell spanning k..k + 1.
    let to_cells = |p: Vec3| (p - grid.origin) / grid.cell + Vec3::splat(0.5);
    let (a, b) = (to_cells(a), to_cells(b));
    let n = Vec3::new(grid.n[0] as f32, grid.n[1] as f32, grid.n[2] as f32);
    // Clip to the grid.
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for axis in 0..3 {
        if d[axis].abs() < 1e-9 {
            if a[axis] < 0.0 || a[axis] >= n[axis] {
                return;
            }
        } else {
            let (ta, tb) = ((0.0 - a[axis]) / d[axis], (n[axis] - a[axis]) / d[axis]);
            t0 = t0.max(ta.min(tb));
            t1 = t1.min(ta.max(tb));
        }
    }
    if t0 >= t1 {
        return;
    }
    let start = a + d * t0;
    let dd = d * (t1 - t0);
    let max = grid.n.map(|v| v as i64 - 1);
    let mut cell: [i64; 3] = std::array::from_fn(|k| (start[k].floor() as i64).clamp(0, max[k]));
    let end = start + dd;
    let last: [i64; 3] = std::array::from_fn(|k| (end[k].floor() as i64).clamp(0, max[k]));
    let mut step = [0i64; 3];
    let mut t_max = [f32::INFINITY; 3];
    let mut t_delta = [f32::INFINITY; 3];
    for k in 0..3 {
        if dd[k] > 0.0 {
            step[k] = 1;
            t_max[k] = (cell[k] as f32 + 1.0 - start[k]) / dd[k];
            t_delta[k] = 1.0 / dd[k];
        } else if dd[k] < 0.0 {
            step[k] = -1;
            t_max[k] = (cell[k] as f32 - start[k]) / dd[k];
            t_delta[k] = -1.0 / dd[k];
        }
    }
    let limit = grid.n.iter().sum::<usize>() + 3;
    for _ in 0..limit {
        visit(grid.index(cell[0] as usize, cell[1] as usize, cell[2] as usize));
        if cell == last {
            return;
        }
        let k = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        if t_max[k] > 1.0 {
            return;
        }
        cell[k] += step[k];
        if cell[k] < 0 || cell[k] > max[k] {
            return;
        }
        t_max[k] += t_delta[k];
    }
}

/// A view's ray to a surface it saw: the surface point, the unit direction
/// from the camera, the surface's unit normal turned to the camera
/// ([`Placed::normal`]), in the world.
#[derive(Clone, Copy)]
struct Ray {
    point: Vec3,
    dir: Vec3,
    normal: Vec3,
    /// How squarely the ray meets the surface: |cos| to the normal.
    facing: f32,
    /// How much the ray counts: `facing`, or less if the normal prior sees
    /// it grazing.
    weight: f32,
}

/// The TSDF on a tile: per sample, the weighted sum of signed distances
/// (world units, positive in front of the surface) and the weight.
pub(super) struct Tsdf {
    sum: Vec<f32>,
    weight: Vec<f32>,
}

/// The TSDF of `grid` from every view's surface pixels within `truncation`
/// of it, and from the priors `gate` allows where those saw little.
pub(super) fn tsdf(
    grid: &Grid,
    maps: &ViewMaps,
    truncation: f32,
    gate: Option<MassGate>,
    progress: Span,
) -> Result<Tsdf, Cancelled> {
    let lo = grid.origin - Vec3::splat(truncation);
    let far = Vec3::new(grid.n[0] as f32, grid.n[1] as f32, grid.n[2] as f32) - Vec3::ONE;
    let hi = grid.origin + far * grid.cell + Vec3::splat(truncation);
    let inside = |p: Vec3| p.cmpge(lo).all() && p.cmple(hi).all();

    // The rays reaching the tile, per view: the splats' and the prior's.
    type Rays = (Vec<Ray>, Vec<Ray>);
    let mut per_view: Vec<(Placed, Rays)> = placed(maps)
        .into_iter()
        .map(|p| (p, Default::default()))
        .collect();
    per_view
        .par_iter_mut()
        .try_for_each(|(view, (rays, prior))| {
            progress.check()?;
            let Some((from, to)) = view.pixels_of_box(lo, hi) else {
                return Ok(());
            };
            for y in from[1]..to[1] {
                for x in from[0]..to[0] {
                    let Some(p) = view.surface(x, y) else {
                        continue;
                    };
                    if !inside(p) {
                        continue;
                    }
                    let dir = (p - view.center).normalize_or_zero();
                    let Some(normal) = view.normal(x, y, p, dir, grid.cell) else {
                        continue;
                    };
                    // Grazing as the normal prior sees it counts too: on noisy
                    // depth, the depth's normal tends to face the camera.
                    let facing = -normal.dot(dir);
                    let mut weight = facing;
                    if let Some(n) = view.map.normal((y * view.map.lens.width + x) as usize) {
                        weight = weight.min(-view.to_world(n).dot(dir));
                        if weight < MIN_FACING {
                            continue;
                        }
                    }
                    rays.push(Ray {
                        point: p,
                        dir,
                        normal,
                        facing,
                        weight,
                    });
                }
            }
            if let Some(gate) = gate {
                for px in view.prior_in(from, to) {
                    let Some(p) = view
                        .prior_point(px)
                        .filter(|&p| inside(p) && gate.allows(p))
                    else {
                        continue;
                    };
                    prior.push(Ray {
                        point: p,
                        dir: (p - view.center).normalize_or_zero(),
                        normal: view.to_world(px.normal),
                        facing: px.facing,
                        weight: px.facing,
                    });
                }
            }
            Ok(())
        })?;
    let (rays, prior): (Vec<Vec<Ray>>, Vec<Vec<Ray>>) =
        per_view.into_iter().map(|(_, r)| r).unzip();
    let (rays, prior): (Vec<Ray>, Vec<Ray>) = (rays.concat(), prior.concat());
    progress.set(0.3)?;
    let mut out = scatter(grid, &rays, truncation, progress.span(0.3, 0.7))?;
    drop(rays);
    if !prior.is_empty() {
        let prior = scatter(grid, &prior, truncation, progress.span(0.7, 1.0))?;
        out.add_where_unseen(&prior);
    }
    Ok(out)
}

/// The TSDF of `rays` on `grid`.
fn scatter(grid: &Grid, rays: &[Ray], truncation: f32, progress: Span) -> Result<Tsdf, Cancelled> {
    // Bands of z planes, one thread each; each ray goes to the bands its
    // stretch of ±truncation reaches, so no two threads write a sample.
    let mut out = Tsdf {
        sum: vec![0.0; grid.len()],
        weight: vec![0.0; grid.len()],
    };
    let nz = grid.n[2];
    let per = nz.div_ceil(rayon::current_num_threads() * 4).max(1);
    let bands = nz.div_ceil(per);
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); bands];
    let plane_of = |z: f32| ((z - grid.origin.z) / grid.cell).round();
    // How far along itself a ray reaches behind its surface.
    let behind = |r: &Ray| BEHIND * grid.cell / r.facing;
    for (k, r) in rays.iter().enumerate() {
        let reach = r.dir.z.abs() * truncation.max(behind(r));
        let (z0, z1) = (plane_of(r.point.z - reach), plane_of(r.point.z + reach));
        let first = ((z0 - 1.0).max(0.0) as usize / per).min(bands - 1);
        let last = ((z1 + 1.0).max(0.0) as usize / per).min(bands - 1);
        for list in &mut lists[first..=last] {
            list.push(k as u32);
        }
    }
    /// A band's planes of the sums and weights, from plane `z0`, and the
    /// rays reaching it.
    struct Band<'a> {
        z0: usize,
        sum: &'a mut [f32],
        weight: &'a mut [f32],
        rays: &'a [u32],
    }
    let plane = grid.plane();
    let mut work: Vec<Band> = out
        .sum
        .chunks_mut(per * plane)
        .zip(out.weight.chunks_mut(per * plane))
        .zip(&lists)
        .enumerate()
        .map(|(b, ((sum, weight), list))| Band {
            z0: b * per,
            sum,
            weight,
            rays: list,
        })
        .collect();
    let total = work.len().max(1);
    let done = AtomicUsize::new(0);
    let band_span = progress;
    let n = grid.n.map(|v| v as i64);
    work.par_iter_mut().try_for_each(|band| {
        let Band {
            z0,
            sum,
            weight,
            rays: list,
        } = band;
        let z1 = (*z0 + sum.len() / plane) as i64;
        let z0 = *z0 as i64;
        for (k, &r) in list.iter().enumerate() {
            if k % 65536 == 0 {
                band_span.check()?;
            }
            let r = rays[r as usize];
            // A ray counts for a ninth in each sample of its tube, as it did
            // averaged over 3 × 3 × 3 samples.
            let w = r.weight / 9.0;
            // A tube 3 samples wide around the ray, from `truncation` in
            // front of its surface to `behind` it, one lattice plane at a
            // time along the axis it runs most along: in each plane the
            // 3 × 3 samples around where the ray crosses it (rays sample
            // thin lines; this evens out what samples between them get).
            // Each sample gets its own distance to the surface's plane, not
            // the ray's: on a slanted ray, the ray may be a cell above the
            // surface right over samples on it.
            let main = r.dir.abs().max_position();
            let [a, b] = [(main + 1) % 3, (main + 2) % 3];
            let at = (r.point - grid.origin) / grid.cell;
            let per_plane = grid.cell / r.dir[main];
            let ends = [
                at[main] - truncation / per_plane,
                at[main] + behind(&r) / per_plane,
            ];
            let mut first = ends[0].min(ends[1]).round().max(0.0) as i64;
            let mut last = (ends[0].max(ends[1]).round() as i64).min(n[main] - 1);
            // Only the planes reaching this band.
            if main == 2 {
                (first, last) = (first.max(z0), last.min(z1 - 1));
            } else if r.dir.z.abs() > 1e-6 {
                // Where the ray's z is within a sample and a half of it.
                let slope = r.dir.z / r.dir[main];
                let m_of = |z: f32| at[main] + (z - at.z) / slope;
                let (p, q) = (m_of(z0 as f32 - 1.5), m_of(z1 as f32 + 0.5));
                first = first.max(p.min(q).floor() as i64);
                last = last.min(p.max(q).ceil() as i64);
            }
            // Index strides per axis within the band, and how much the
            // distance changes a sample along each.
            let stride = [1, n[0], n[0] * n[1]];
            let step_d = r.normal * grid.cell;
            for m in first..=last {
                let q = at + r.dir * ((m as f32 - at[main]) * per_plane / grid.cell);
                let (ca, cb) = (q[a].round() as i64, q[b].round() as i64);
                let (mut lo, mut hi) = ([0i64; 3], [0i64; 3]);
                (lo[main], hi[main]) = (m, m + 1);
                (lo[a], hi[a]) = ((ca - 1).max(0), (ca + 2).min(n[a]));
                (lo[b], hi[b]) = ((cb - 1).max(0), (cb + 2).min(n[b]));
                (lo[2], hi[2]) = (lo[2].max(z0), hi[2].min(z1));
                if (0..3).any(|k| lo[k] >= hi[k]) {
                    continue;
                }
                let corner = Vec3::new(lo[0] as f32, lo[1] as f32, lo[2] as f32);
                let d0 = (grid.origin + corner * grid.cell - r.point).dot(r.normal);
                let i0 = lo[0] + lo[1] * stride[1] + (lo[2] - z0) * stride[2];
                for ja in 0..hi[a] - lo[a] {
                    for jb in 0..hi[b] - lo[b] {
                        let d = d0 + ja as f32 * step_d[a] + jb as f32 * step_d[b];
                        let i = (i0 + ja * stride[a] + jb * stride[b]) as usize;
                        sum[i] += w * d.clamp(-truncation, truncation);
                        weight[i] += w;
                    }
                }
            }
        }
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        band_span.set(d as f32 / total as f32)
    })?;
    Ok(out)
}

impl Tsdf {
    /// Adds `prior` (a TSDF from priors) where this one saw too little to
    /// replace the opacity field: in full where it saw nothing, not at all
    /// where it saw enough. Where both saw a little, the distance is their
    /// mean with the prior's weighed down by [`PRIOR_WEIGHT`], but it counts
    /// as seen by both: the prior's views are views of the spot too.
    fn add_where_unseen(&mut self, prior: &Tsdf) {
        for i in 0..self.sum.len() {
            let share = (1.0 - self.weight[i] / FULL_WEIGHT).max(0.0);
            let pw = prior.weight[i];
            if share == 0.0 || pw <= 0.0 {
                continue;
            }
            let (w, a) = (self.weight[i], share * PRIOR_WEIGHT);
            let mean = (self.sum[i] + a * prior.sum[i]) / (w + a * pw);
            self.weight[i] = w + share * pw;
            self.sum[i] = mean * self.weight[i];
        }
    }

    /// Blends the TSDF into the opacity `field` where views saw it: the
    /// signed distance as an opacity whose `level` crossing is the zero
    /// crossing, from 0 a `cell` in front to 1 a `cell` behind, weighted by
    /// how many views saw the sample. Steeper than the truncation: as a
    /// ramp over all of it, a thin sheet seen from one side (a lawn) came
    /// out less solid than its splats under the surface, and the blur took
    /// it away.
    pub fn blend_into(&self, field: &mut [f32], level: f32, cell: f32) {
        for (i, v) in field.iter_mut().enumerate() {
            let w = self.weight[i];
            if w <= 0.0 {
                continue;
            }
            let d = (self.sum[i] / w / cell).clamp(-1.0, 1.0);
            let seen = if d >= 0.0 {
                level * (1.0 - d)
            } else {
                // Behind their surface the views only say it's solid, not
                // how much: they don't thin what the splats made more solid
                // (a thin sheet the views reach only from above its surface
                // would come out thinner still).
                (level + (1.0 - level) * -d).max(*v)
            };
            let t = (w / FULL_WEIGHT).min(1.0);
            *v += (seen - *v) * t;
        }
    }

    /// Whether sample `i` was seen well enough to override the opacity field.
    pub fn is_seen(&self, i: usize) -> bool {
        self.weight[i] >= FULL_WEIGHT
    }
}

/// Samples within this many cells of a vertex place it when sharpening.
const SHARPEN_RADIUS: f32 = 1.5;
/// Sharpening moves vertices no further than this many cells.
const SHARPEN_MOVE: f32 = 1.0;
/// Vertices whose samples cover less than this many cells² of surface
/// (summed over views, times facing) stay where they are.
const SHARPEN_MIN_WEIGHT: f32 = 2.0;
/// How strongly a sharpened vertex is held where it was, against its
/// samples' planes (a share of their weight): it moves ~90 % of the way to
/// a plane, and along a plane or an edge only this keeps it.
const SHARPEN_HOLD: f32 = 0.1;

/// A point of a view's surface with the normal prior there, in the world.
#[derive(Clone, Copy)]
struct NormalSample {
    point: Vec3,
    normal: Vec3,
    /// The surface area its pixel covers, in cells², times facing: each
    /// view counts by how much and how squarely it sees a spot, however
    /// fine its pixels.
    weight: f32,
}

/// Sharpens a tile's surface with the views' normal priors: each vertex goes to where the planes
/// of the views' surface samples within [`SHARPEN_RADIUS`] cells of it
/// meet (their point from the splats' or the depth prior's depth, their
/// normal from the normal prior), least squares, held a little where it
/// was. On a flat patch that's the views' plane; where planes meet, an
/// edge or corner, which the blur and the smoothing round off. As dual
/// contouring places vertices (Ju et al. 2002, "Dual contouring of
/// Hermite data"); it combines positions with normals as Nehab et al. 2005
/// do ("Efficiently combining positions and normals for precise 3D
/// geometry").
///
/// Samples facing away from a vertex's normal belong to another side (a
/// thin wall's back) and don't count. `cubes` are the vertices' lattice
/// cubes ([`super::surface::cube_id`]), `pinned` vertices stay put. Returns
/// how many vertices moved.
#[expect(
    clippy::too_many_arguments,
    reason = "the mesh, the views and the lattice it is fitted to are separate inputs of one step"
)]
pub(super) fn sharpen(
    grid: &Grid,
    maps: &ViewMaps,
    gate: Option<MassGate>,
    positions: &mut [Vec3],
    indices: &[u32],
    cubes: &[u64],
    pinned: &[bool],
    progress: Span,
) -> Result<usize, Cancelled> {
    let Some(samples) = normal_samples(grid, maps, gate, &progress)? else {
        return Ok(0);
    };
    progress.set(0.4)?;
    let by_cube = SamplesByCube::new(grid, &samples);
    progress.set(0.6)?;

    // Each vertex's cube on this tile.
    let [gx, gy, _] = grid.global.map(|g| g as u64 - 1);
    let local = |id: u64| -> [i64; 3] {
        let g = [id % gx, id / gx % gy, id / (gx * gy)];
        std::array::from_fn(|a| g[a] as i64 - grid.offset[a] as i64)
    };
    let normals = super::surface::vertex_normals(positions, indices);
    let before = positions.to_vec();
    let moved = AtomicUsize::new(0);
    gw_core::parallel::for_each_chunk(positions, progress.span(0.6, 1.0), |first, out| {
        for (k, out) in out.iter_mut().enumerate() {
            let v = first + k;
            if pinned[v] {
                continue;
            }
            let fit = sharpened(
                grid,
                &samples,
                &by_cube,
                before[v],
                normals[v],
                local(cubes[v]),
            );
            if let Some(p) = fit {
                *out = p;
                moved.fetch_add(1, Ordering::Relaxed);
            }
        }
    })?;
    Ok(moved.into_inner())
}

/// The views' surface points with normal priors on `grid`'s lattice, and
/// the prior's where `gate` lets them in; `None` if no view has normals.
fn normal_samples(
    grid: &Grid,
    maps: &ViewMaps,
    gate: Option<MassGate>,
    progress: &Span,
) -> Result<Option<Vec<NormalSample>>, Cancelled> {
    let cell = grid.cell;
    let lo = grid.origin;
    let far = Vec3::new(grid.n[0] as f32, grid.n[1] as f32, grid.n[2] as f32) - Vec3::ONE;
    let hi = grid.origin + far * cell;
    let inside = |p: Vec3| p.cmpge(lo).all() && p.cmple(hi).all();

    let mut per_view: Vec<(Placed, Vec<NormalSample>)> = placed(maps)
        .into_iter()
        .filter(|p| !p.map.normals.is_empty())
        .map(|p| (p, Vec::new()))
        .collect();
    if per_view.is_empty() {
        return Ok(None);
    }
    per_view.par_iter_mut().try_for_each(|(view, samples)| {
        progress.check()?;
        let Some((from, to)) = view.pixels_of_box(lo, hi) else {
            return Ok(());
        };
        let focal = view.map.lens.focal.x as f32;
        let mut add = |p: Vec3, n: Vec3| {
            let to = p - view.center;
            let dist = to.length();
            let n = view.to_world(n);
            let facing = -n.dot(to / dist);
            if facing >= MIN_FACING {
                let side = dist / focal / cell;
                samples.push(NormalSample {
                    point: p,
                    normal: n,
                    // Area on the surface (side² / facing) × facing.
                    weight: side * side,
                });
            }
        };
        let w = view.map.lens.width;
        for y in from[1]..to[1] {
            for x in from[0]..to[0] {
                if let (Some(p), Some(n)) = (
                    view.surface(x, y).filter(|&p| inside(p)),
                    view.map.normal((y * w + x) as usize),
                ) {
                    add(p, n);
                }
            }
        }
        if let Some(gate) = gate {
            for px in view.prior_in(from, to) {
                if let (Some(p), Some(n)) = (
                    view.prior_point(px)
                        .filter(|&p| inside(p) && gate.allows(p)),
                    view.map.normal(px.index as usize),
                ) {
                    add(p, n);
                }
            }
        }
        Ok(())
    })?;
    Ok(Some(per_view.into_iter().flat_map(|(_, s)| s).collect()))
}

/// Samples by lattice cube (a counting sort): those of cube `c` are
/// `order[start[c]..start[c + 1]]`. Cubes are indexed like their first
/// sample.
struct SamplesByCube {
    start: Vec<u32>,
    order: Vec<u32>,
}

impl SamplesByCube {
    fn new(grid: &Grid, samples: &[NormalSample]) -> Self {
        let cell = grid.cell;
        let cube_of = |p: Vec3| -> Option<usize> {
            let u = ((p - grid.origin) / cell).floor();
            let n = grid.n;
            ((0..3).all(|a| u[a] >= 0.0 && (u[a] as usize) < n[a] - 1))
                .then(|| grid.index(u.x as usize, u.y as usize, u.z as usize))
        };
        let keys: Vec<u32> = samples
            .iter()
            .map(|s| cube_of(s.point).map_or(u32::MAX, |c| c as u32))
            .collect();
        let mut start = vec![0u32; grid.len() + 1];
        for &k in &keys {
            if k != u32::MAX {
                start[k as usize + 1] += 1;
            }
        }
        for i in 0..grid.len() {
            start[i + 1] += start[i];
        }
        let mut next = start.clone();
        let mut order = vec![0u32; start[grid.len()] as usize];
        for (s, &k) in keys.iter().enumerate() {
            if k != u32::MAX {
                order[next[k as usize] as usize] = s as u32;
                next[k as usize] += 1;
            }
        }
        Self { start, order }
    }

    /// The indices of cube `c`'s samples.
    fn of(&self, c: usize) -> &[u32] {
        &self.order[self.start[c] as usize..self.start[c + 1] as usize]
    }
}

/// Where the vertex at `p0` with `normal`, in lattice cube `c` (on this
/// tile), moves to: the point nearest the planes of the samples around it
/// that face its way, held towards `p0`, and at most [`SHARPEN_MOVE`] cells
/// off. `None` if too few samples are around, or they leave it undecided.
fn sharpened(
    grid: &Grid,
    samples: &[NormalSample],
    by_cube: &SamplesByCube,
    p0: Vec3,
    normal: Vec3,
    c: [i64; 3],
) -> Option<Vec3> {
    let cell = grid.cell;
    let radius = SHARPEN_RADIUS * cell;
    let reach = SHARPEN_RADIUS.ceil() as i64;
    let n = grid.n.map(|v| v as i64 - 1);
    // Σ w n nᵀ, Σ w n (n · p) and Σ w.
    let (mut a, mut b, mut total) = (glam::Mat3::ZERO, Vec3::ZERO, 0.0);
    for z in (c[2] - reach).max(0)..=(c[2] + reach).min(n[2] - 1) {
        for y in (c[1] - reach).max(0)..=(c[1] + reach).min(n[1] - 1) {
            for x in (c[0] - reach).max(0)..=(c[0] + reach).min(n[0] - 1) {
                let i = grid.index(x as usize, y as usize, z as usize);
                for &s in by_cube.of(i) {
                    let s = &samples[s as usize];
                    if s.normal.dot(normal) <= 0.0
                        || (s.point - p0).length_squared() > radius * radius
                    {
                        continue;
                    }
                    let wn = s.normal * s.weight;
                    a += glam::Mat3::from_cols(wn * s.normal.x, wn * s.normal.y, wn * s.normal.z);
                    b += wn * s.normal.dot(s.point);
                    total += s.weight;
                }
            }
        }
    }
    if total < SHARPEN_MIN_WEIGHT {
        return None;
    }
    let hold = SHARPEN_HOLD * total;
    let m = a + glam::Mat3::from_diagonal(Vec3::splat(hold));
    let p = m.inverse() * (b + p0 * hold);
    if !p.is_finite() {
        return None;
    }
    let step = p - p0;
    Some(p0 + step.clamp_length_max(SHARPEN_MOVE * cell))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(n: usize) -> Grid {
        Grid {
            n: [n; 3],
            origin: Vec3::ZERO,
            cell: 1.0,
            offset: [0; 3],
            global: [n; 3],
        }
    }

    #[test]
    fn walks_visit_each_crossed_cell_once_in_order() {
        let g = grid(10);
        let mut seen = Vec::new();
        walk(
            &g,
            Vec3::new(0.2, 1.0, 1.0),
            Vec3::new(5.2, 1.0, 1.0),
            |i| seen.push(i),
        );
        let want: Vec<usize> = (0..=5).map(|x| g.index(x, 1, 1)).collect();
        assert_eq!(seen, want);
        // A diagonal from outside the grid: clipped, 6-connected steps.
        seen.clear();
        walk(&g, Vec3::splat(-5.0), Vec3::splat(4.0), |i| seen.push(i));
        assert_eq!(seen.first(), Some(&g.index(0, 0, 0)));
        assert_eq!(seen.last(), Some(&g.index(4, 4, 4)));
        let unique: std::collections::HashSet<_> = seen.iter().collect();
        assert_eq!(unique.len(), seen.len());
        assert!(seen.len() >= 13, "{}", seen.len());
        // Entirely outside.
        seen.clear();
        walk(
            &g,
            Vec3::new(-3.0, 20.0, 1.0),
            Vec3::new(5.0, 20.0, 1.0),
            |i| seen.push(i),
        );
        assert!(seen.is_empty());
    }
}
