//! Sharpening the finished surface with the views' normal priors: each
//! vertex goes where the planes the views see around it meet ([`sharpen`]).

use std::sync::atomic::{AtomicUsize, Ordering};

use glam::Vec3;
use gw_core::capture::depth::{MIN_FACING, ViewMaps};
use gw_core::progress::{Cancelled, Span};
use rayon::prelude::*;

use super::{MassGate, Placed, placed};
use crate::field::Grid;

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
/// cubes ([`crate::surface::cube_id`]), `pinned` vertices stay put. Returns
/// how many vertices moved.
#[expect(
    clippy::too_many_arguments,
    reason = "the mesh, the views and the lattice it is fitted to are separate inputs of one step"
)]
pub(crate) fn sharpen(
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
    let normals = crate::surface::vertex_normals(positions, indices);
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
