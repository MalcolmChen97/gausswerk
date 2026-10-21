//! What a capture's views add to meshing (stage 3 of
//! `docs/design/capture-priors.md`). Each view's map of the splats' surface
//! depth ([`ViewMaps`]) says where the surface is, seen from where, and that
//! the space between the camera and it is empty:
//!
//! - **Free space** (the whole lattice, coarse): rays from a view's camera to
//!   just before the surface it saw cross empty space. Samples crossed by a
//!   few rays seed the flood fill that carves empty space; opaque samples
//!   several views saw through, with hardly a surface seen around them, are
//!   floaters and are carved too.
//! - **TSDF** (per tile): the samples along each ray within the truncation
//!   distance of its surface get the signed distance to it (positive in
//!   front), averaged over the views (Curless & Levoy 1996, "A volumetric
//!   method for building complex models from range images"). Where enough
//!   views saw a sample, that replaces the opacity field, so the surface lies
//!   where the views see it rather than around the outermost splats.
//!
//! Only views' *surface* pixels count (`ViewDepth::solid`): where the splats
//! are thin or missing, a view says nothing, so holes in the splats don't
//! let rays carve through walls.
//!
//! There, a view's depth prior can speak instead (stage 4; `ViewMap::prior`,
//! refit to the splats' depth): its rays seed empty space in front of it, its
//! surface makes coarse samples solid so empty space doesn't leak through,
//! and it adds to the TSDF at a lower weight where the splats' views saw
//! little. Only near splat mass ([`MassGate`]): priors still show what the
//! user deleted, and they should fill holes, not make new geometry.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use glam::{DQuat, DVec2, DVec3, Mat4, Vec3};

use super::field::Grid;
use super::parallel::{parallel, thread_count};
use crate::capture::depth::{MIN_FACING, PriorPixel, ViewMap, ViewMaps};
use crate::progress::{Cancelled, Span};

/// Rays per view for free space, evenly picked from its surface pixels.
const CARVE_RAYS: usize = 4096;
/// Coarse samples at least this many rays crossed are seen to be empty.
const SEEN_EMPTY: u32 = 2;
/// Opaque coarse samples at least this many rays crossed, more than
/// [`FLOATER_RATIO`] × the surfaces seen in and around them, are floaters.
const FLOATER_THROUGH: u32 = 3;
const FLOATER_RATIO: u32 = 4;
/// The TSDF's truncation distance, in cells.
pub(super) const TRUNCATION: f32 = 3.0;
/// TSDF weight (about views × 2 steps per sample) at which it replaces
/// the opacity field entirely.
const FULL_WEIGHT: f32 = 4.0;
/// A prior's weight in the TSDF's distance where the splats' views saw a
/// little too, against theirs of 1.
const PRIOR_WEIGHT: f32 = 0.3;
/// Prior rays carve empty space up to this many times their view's prior
/// error (× distance) before their surface, if that's more than the
/// truncation.
const PRIOR_MARGIN: f32 = 3.0;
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

    /// How squarely the ray `dir` through pixel `(x, y)` meets the surface
    /// `p` it shows: |cos| of the angle to the surface's normal, from the
    /// neighbouring pixels' surface points. `None` at the map's edges and
    /// the surface's, and where the ray grazes it (cos < [`MIN_FACING`]):
    /// along a grazing ray, samples beside the surface would count as in
    /// front of or behind it.
    fn facing(&self, x: u32, y: u32, p: Vec3, dir: Vec3) -> Option<f32> {
        let lens = &self.map.lens;
        let side = |a: Option<u32>, b: Option<u32>| -> Option<Vec3> {
            let (ax, ay) = (a.unwrap_or(x), b.unwrap_or(y));
            (ax < lens.width && ay < lens.height).then_some(())?;
            Some(self.surface(ax, ay)? - p)
        };
        // A neighbour on either side along each axis.
        let u = side(Some(x + 1), None).or_else(|| side(x.checked_sub(1), None).map(|v| -v))?;
        let v = side(None, Some(y + 1)).or_else(|| side(None, y.checked_sub(1)).map(|v| -v))?;
        let cos = u.cross(v).normalize_or_zero().dot(dir).abs();
        (cos >= MIN_FACING).then_some(cos)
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
    /// Per sample: crossed by rays and not opaque.
    pub seen: Vec<bool>,
    /// Per sample: an opaque floater the views saw through.
    pub floaters: Vec<bool>,
    /// Per sample: not opaque, but priors of several views show a surface
    /// there.
    pub prior_solid: Vec<bool>,
}

/// Casts up to [`CARVE_RAYS`] rays per view through `grid` (a coarse
/// lattice whose opacity field is `field`), each from the camera to
/// `truncation` before the surface it saw, and as many through the views'
/// priors that `gate` allows. Floaters are judged by the splats' views
/// alone: prior rays don't count as seeing through them (a prior may miss
/// what the splats have), nor prior surfaces as surfaces around them.
pub(super) fn free_space(
    grid: &Grid,
    field: &[f32],
    level: f32,
    maps: &ViewMaps,
    truncation: f32,
    gate: Option<MassGate>,
    progress: Span,
) -> Result<FreeSpace, Cancelled> {
    let counters = || -> Vec<AtomicU32> { (0..grid.len()).map(|_| AtomicU32::new(0)).collect() };
    let (through, hits) = (counters(), counters());
    // Only made if there are priors.
    let has_prior = gate.is_some() && maps.views.iter().any(|v| !v.prior.is_empty());
    let prior_counters = || if has_prior { counters() } else { Vec::new() };
    let (prior_through, prior_hits, prior_views) =
        (prior_counters(), prior_counters(), prior_counters());
    let mut views = placed(maps);
    let total = views.len().max(1);
    let done = AtomicUsize::new(0);
    parallel(&mut views, |view| {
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
                if dist <= truncation {
                    continue;
                }
                let end = view.center + to * ((dist - truncation) / dist);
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
                let to = p - view.center;
                let dist = to.length();
                let margin = truncation.max(PRIOR_MARGIN * view.map.prior_error * dist);
                if dist <= margin {
                    continue;
                }
                let end = view.center + to * ((dist - margin) / dist);
                walk(grid, view.center, end, |i| {
                    prior_through[i].fetch_add(1, Ordering::Relaxed);
                });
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
    let (prior_through, prior_hits, prior_views) =
        (take(prior_through), take(prior_hits), take(prior_views));
    let [nx, ny, nz] = grid.n;
    let mut seen = vec![false; grid.len()];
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
                    let surface = has_prior
                        && prior_views[i] >= PRIOR_SOLID_VIEWS
                        && prior_hits[i] >= crossed;
                    let all = crossed + if has_prior { prior_through[i] } else { 0 };
                    if surface {
                        prior_solid[i] = true;
                    } else {
                        seen[i] = all >= SEEN_EMPTY;
                    }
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
        seen,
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
/// from the camera, in the world.
#[derive(Clone, Copy)]
struct Ray {
    point: Vec3,
    dir: Vec3,
    /// How squarely the ray meets the surface ([`Placed::facing`]).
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
    parallel(&mut per_view, |(view, (rays, prior))| {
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
                let Some(facing) = view.facing(x, y, p, dir) else {
                    continue;
                };
                rays.push(Ray {
                    point: p,
                    dir,
                    weight: facing,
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

/// The TSDF of `rays` on `grid`, averaged over 3 × 3 × 3.
fn scatter(grid: &Grid, rays: &[Ray], truncation: f32, progress: Span) -> Result<Tsdf, Cancelled> {
    // Bands of z planes, one thread each; each ray goes to the bands its
    // stretch of ±truncation reaches, so no two threads write a sample.
    let mut out = Tsdf {
        sum: vec![0.0; grid.len()],
        weight: vec![0.0; grid.len()],
    };
    let nz = grid.n[2];
    let per = nz.div_ceil(thread_count() * 4).max(1);
    let bands = nz.div_ceil(per);
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); bands];
    let plane_of = |z: f32| ((z - grid.origin.z) / grid.cell).round();
    for (k, r) in rays.iter().enumerate() {
        let (z0, z1) = (
            plane_of(r.point.z - r.dir.z.abs() * truncation),
            plane_of(r.point.z + r.dir.z.abs() * truncation),
        );
        let first = (z0.max(0.0) as usize / per).min(bands - 1);
        let last = (z1.max(0.0) as usize / per).min(bands - 1);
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
    let step = 0.5 * grid.cell;
    let steps = (truncation / step).ceil() as i32;
    let total = work.len().max(1);
    let done = AtomicUsize::new(0);
    let band_span = progress;
    parallel(&mut work, |band| {
        let Band {
            z0,
            sum,
            weight,
            rays: list,
        } = band;
        let z1 = *z0 + sum.len() / plane;
        for (k, &r) in list.iter().enumerate() {
            if k % 65536 == 0 {
                band_span.check()?;
            }
            let r = rays[r as usize];
            let mut last = usize::MAX;
            for s in -steps..=steps {
                let s = s as f32 * step;
                let p = r.point + r.dir * s;
                let u = ((p - grid.origin) / grid.cell).round();
                if (0..3).any(|a| u[a] < 0.0 || u[a] >= grid.n[a] as f32) {
                    continue;
                }
                let z = u.z as usize;
                if z < *z0 || z >= z1 {
                    continue;
                }
                let i = grid.index(u.x as usize, u.y as usize, z - *z0);
                if i == last {
                    continue;
                }
                last = i;
                sum[i] -= r.weight * s.clamp(-truncation, truncation);
                weight[i] += r.weight;
            }
        }
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        band_span.set(d as f32 / total as f32)
    })?;
    // Rays sample thin lines, so neighbouring samples get uneven weight;
    // averaged over 3 × 3 × 3 they show what the views saw around them.
    if !rays.is_empty() {
        box_average(&mut out.sum, grid.n);
        box_average(&mut out.weight, grid.n);
    }
    Ok(out)
}

/// Replaces each value of a grid with the sum of the (up to) three along
/// each axis around it, divided by three, one axis after another.
fn box_average(values: &mut [f32], n: [usize; 3]) {
    let [nx, ny, nz] = n;
    let plane = nx * ny;
    if plane == 0 {
        return;
    }
    // Along a line of `len` values `stride` apart, starting at `first`.
    fn line(values: &mut [f32], first: usize, stride: usize, len: usize, old: &mut Vec<f32>) {
        old.clear();
        old.extend((0..len).map(|k| values[first + k * stride]));
        for k in 0..len {
            let mut sum = old[k];
            if k > 0 {
                sum += old[k - 1];
            }
            if k + 1 < len {
                sum += old[k + 1];
            }
            values[first + k * stride] = sum / 3.0;
        }
    }
    // x and y within each z plane, planes on several threads.
    let mut planes: Vec<&mut [f32]> = values.chunks_mut(plane).collect();
    let _ = parallel(&mut planes, |p| {
        let mut old = Vec::new();
        for y in 0..ny {
            line(p, y * nx, 1, nx, &mut old);
        }
        for x in 0..nx {
            line(p, x, nx, ny, &mut old);
        }
        Ok(())
    });
    // z: each plane from the old planes around it.
    let mut before = vec![0.0; plane];
    let mut now = vec![0.0; plane];
    for z in 0..nz {
        now.copy_from_slice(&values[z * plane..(z + 1) * plane]);
        let (head, tail) = values.split_at_mut((z + 1) * plane);
        let out = &mut head[z * plane..];
        let after = (z + 1 < nz).then(|| &tail[..plane]);
        for i in 0..plane {
            let mut sum = now[i];
            if z > 0 {
                sum += before[i];
            }
            if let Some(after) = after {
                sum += after[i];
            }
            out[i] = sum / 3.0;
        }
        std::mem::swap(&mut before, &mut now);
    }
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
    /// crossing (0 at `truncation` in front, 1 at `truncation` behind),
    /// weighted by how many views saw the sample.
    pub fn blend_into(&self, field: &mut [f32], level: f32, truncation: f32) {
        for (i, v) in field.iter_mut().enumerate() {
            let w = self.weight[i];
            if w <= 0.0 {
                continue;
            }
            let d = (self.sum[i] / w / truncation).clamp(-1.0, 1.0);
            let seen = if d >= 0.0 {
                level * (1.0 - d)
            } else {
                level + (1.0 - level) * -d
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

    #[test]
    fn box_averages_match_a_plain_sum() {
        let n = [5, 4, 3];
        let len = n[0] * n[1] * n[2];
        let values: Vec<f32> = (0..len).map(|i| ((i * 37) % 11) as f32).collect();
        let mut fast = values.clone();
        box_average(&mut fast, n);
        let at = |x: i64, y: i64, z: i64| -> f32 {
            if x < 0 || y < 0 || z < 0 || x >= n[0] as i64 || y >= n[1] as i64 || z >= n[2] as i64 {
                return 0.0;
            }
            values[(z as usize * n[1] + y as usize) * n[0] + x as usize]
        };
        for z in 0..n[2] as i64 {
            for y in 0..n[1] as i64 {
                for x in 0..n[0] as i64 {
                    let mut sum = 0.0;
                    for dz in -1..=1 {
                        for dy in -1..=1 {
                            for dx in -1..=1 {
                                sum += at(x + dx, y + dy, z + dz);
                            }
                        }
                    }
                    let got = fast[(z as usize * n[1] + y as usize) * n[0] + x as usize];
                    assert!(
                        (got - sum / 27.0).abs() < 1e-4,
                        "{x} {y} {z}: {got} vs {}",
                        sum / 27.0
                    );
                }
            }
        }
    }
}
