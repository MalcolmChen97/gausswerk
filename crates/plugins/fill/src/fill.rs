//! Filling holes in roughly flat surfaces, such as ground that no photo saw
//! from above.
//!
//! The selected surface is treated as a height field over a plane (the
//! selection's principal frame, Y = normal), which turns hole filling into
//! 2D image inpainting on a grid of cells:
//!
//! 1. Each selected splat's footprint is laid onto the grid, giving per
//!    cell a coverage (how opaque the surface looks straight on), a height
//!    and a color. Splats far above or below the surface (floaters) are
//!    ignored; the surface height is found coarse to fine for that.
//! 2. Cells with low coverage are holes; by default only holes enclosed by
//!    surface are filled, not the area around the selection's edge.
//! 3. Hole heights and base colors are interpolated from the surroundings
//!    (push-pull), and each hole cell copies the fine detail of a random
//!    nearby covered cell, so the patch gets the surface's texture rather
//!    than a smooth smear.
//! 4. One flat splat per hole cell, turned to the interpolated surface, tops
//!    the coverage up.

use std::collections::VecDeque;
use std::ops::{Add, Mul};

use glam::{Mat3, Quat, Vec2, Vec3};
use gw_core::bounds::even_range;
use gw_core::encoding::{logit, sh_dc_to_rgb};
use gw_core::primitive::{SplatStyle, Surfel, surfels_to_cloud};
use gw_core::progress::{Cancelled, Progress, Span};
use gw_core::{Document, SplatCloud, Trs};
use gw_plugin_api::{glam, gw_core};

/// At most this many cells along each side of the grid; coarser cells are
/// used for larger selections.
const MAX_CELLS: usize = 2048;

/// Footprints are cut off at this many cells from a splat's center, so huge
/// blurry splats don't take long.
const MAX_REACH: i64 = 32;

/// Cells around a hole that are topped up too, where the surface fades out.
const RING: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FillSettings {
    /// Size of a grid cell in world units. Each hole cell gets one splat.
    pub cell: f32,
    /// Cells covered less than this (0..1) are holes.
    pub threshold: f32,
    /// How far splats may lie off the surface, in cells, and still count as
    /// part of it.
    pub band: f32,
    /// Fill only holes surrounded by surface, not low coverage reaching the
    /// edge of the selected area.
    pub enclosed_only: bool,
    pub style: SplatStyle,
    /// Random offset of each splat within the surface, as a fraction of a cell.
    pub jitter: f32,
    /// Random brightness change per splat (1 ± variation).
    pub variation: f32,
    pub seed: u64,
}

impl Default for FillSettings {
    fn default() -> Self {
        Self {
            cell: 0.02,
            threshold: 0.5,
            band: 3.0,
            enclosed_only: true,
            style: SplatStyle::default(),
            jitter: 0.3,
            variation: 0.0,
            seed: 1,
        }
    }
}

/// The splats that fill the holes.
pub struct Fill {
    /// The new splats, in the frame's local space.
    pub splats: SplatCloud,
    /// Local-to-world transform of the frame: origin on the surface in the
    /// middle of the selection, Y along its normal.
    pub frame: Trs,
    /// Grid size in cells, and the cell size used (larger than asked for
    /// when the selection needs more than [`MAX_CELLS`] per side).
    pub grid: [usize; 2],
    pub cell: f32,
    /// Number of hole cells found. A ring around them, where the surface
    /// fades out, is topped up too, so there are usually more new splats.
    pub holes: usize,
}

/// A selected splat as the grid sees it, in the frame's coordinates.
struct Source {
    position: Vec3,
    /// In-plane (XZ) covariance: xx, xz, zz.
    cov: [f32; 3],
    alpha: f32,
    color: Vec3,
}

/// A source's footprint on the grid, smoothed to the cell size.
struct Footprint {
    /// Inverse in-plane covariance: xx, xz, zz.
    inv: [f32; 3],
    /// Reach in cells along X and Z.
    reach: [i64; 2],
    alpha: f32,
}

struct Grid {
    nx: usize,
    nz: usize,
    cell: f32,
    /// Frame coordinates of the corner of cell (0, 0).
    origin: Vec2,
}

impl Grid {
    fn center(&self, i: usize, j: usize) -> Vec2 {
        self.origin + (Vec2::new(i as f32, j as f32) + 0.5) * self.cell
    }

    /// The cell holding frame point `p` (x, z), clamped to the grid.
    fn cell_of(&self, p: Vec2) -> (usize, usize) {
        let c = ((p - self.origin) / self.cell).floor();
        (
            (c.x.max(0.0) as usize).min(self.nx - 1),
            (c.y.max(0.0) as usize).min(self.nz - 1),
        )
    }

    fn len(&self) -> usize {
        self.nx * self.nz
    }
}

/// Per-cell sums from laying footprints onto the grid.
struct Accumulated {
    /// Sum of footprint weights.
    weight: Vec<f32>,
    /// Weighted sums of height and color.
    height: Vec<f32>,
    color: Vec<Vec3>,
    /// Product of (1 − footprint opacity): light let through.
    transmittance: Vec<f32>,
}

impl Accumulated {
    fn mean_height(&self, k: usize) -> f32 {
        self.height[k] / self.weight[k].max(1e-12)
    }

    fn mean_color(&self, k: usize) -> Vec3 {
        self.color[k] / self.weight[k].max(1e-12)
    }
}

/// Fills holes in the selected surface. `rotation` is the frame to work in,
/// with its Y along the surface normal (as `bounds::principal_frame` gives
/// for a flat selection). `None` if nothing is selected.
pub fn fill_holes(doc: &Document, rotation: Quat, settings: &FillSettings) -> Option<Fill> {
    FillSource::gather(doc, rotation)?
        .fill(settings, &Progress::default())
        .ok()
        .flatten()
}

/// The selected splats, gathered from the document for [`FillSource::fill`].
/// Gathering needs the document; filling doesn't, so it can run on another
/// thread while the document stays with the UI.
pub struct FillSource {
    rotation: Quat,
    sources: Vec<Source>,
}

impl FillSource {
    /// The selected splats in the frame `rotation` (Y = the surface normal).
    /// `None` if nothing is selected.
    pub fn gather(doc: &Document, rotation: Quat) -> Option<Self> {
        let sources = gather(doc, rotation);
        (!sources.is_empty()).then_some(Self { rotation, sources })
    }

    /// Number of selected splats.
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Fills the holes (see [`fill_holes`]), reporting to `progress` and
    /// stopping early if it's cancelled. `Ok(None)` if the selection has no
    /// extent to put a grid on.
    pub fn fill(
        &self,
        settings: &FillSettings,
        progress: &Progress,
    ) -> Result<Option<Fill>, Cancelled> {
        fill_sources(&self.sources, self.rotation, settings, progress)
    }
}

fn fill_sources(
    sources: &[Source],
    rotation: Quat,
    settings: &FillSettings,
    progress: &Progress,
) -> Result<Option<Fill>, Cancelled> {
    // The grid spans the bulk of the selection; the frame's origin is in its
    // middle, at the selection's median height.
    let mut xs: Vec<f32> = sources.iter().map(|s| s.position.x).collect();
    let mut zs: Vec<f32> = sources.iter().map(|s| s.position.z).collect();
    let mut ys: Vec<f32> = sources.iter().map(|s| s.position.y).collect();
    let (Some((x0, x1)), Some((z0, z1))) = (even_range(&mut xs), even_range(&mut zs)) else {
        return Ok(None);
    };
    let mid = ys.len() / 2;
    let base = *ys.select_nth_unstable_by(mid, f32::total_cmp).1;
    let extent = Vec2::new(x1 - x0, z1 - z0).max(Vec2::splat(1e-6));
    let cell = settings
        .cell
        .max(extent.max_element() / MAX_CELLS as f32)
        .max(1e-6);
    let grid = Grid {
        nx: ((extent.x / cell).ceil() as usize).max(1),
        nz: ((extent.y / cell).ceil() as usize).max(1),
        cell,
        origin: Vec2::new(x0, z0),
    };
    let footprints: Vec<Footprint> = sources.iter().map(|s| footprint(s, cell)).collect();

    // The surface's height, coarse to fine: a wide band around the median
    // plane first, which only drops far floaters, then narrower bands around
    // the heights found so far.
    let band = settings.band.max(0.5) * cell;
    let mut surface = vec![base; grid.len()];
    let mut wide = (extent.max_element() * 0.25).max(band);
    // Passes: wide, wide / 4, … down to band. They take most of the time.
    let passes = 1 + (wide / band).log(4.0).ceil().max(0.0) as usize;
    let mut pass = 0;
    let acc = loop {
        let last = wide <= band;
        let span = progress.span(
            0.9 * pass as f32 / passes as f32,
            0.9 * (pass + 1) as f32 / passes as f32,
        );
        let acc = accumulate(&grid, sources, &footprints, &surface, wide.max(band), span)?;
        pass += 1;
        let heights: Vec<f32> = (0..grid.len()).map(|k| acc.mean_height(k)).collect();
        let weights: Vec<f32> = acc.transmittance.iter().map(|t| 1.0 - t).collect();
        surface = push_pull(grid.nx, grid.nz, &heights, &weights);
        if last {
            break acc;
        }
        wide = (wide / 4.0).max(band);
    };

    progress.set(0.9)?;
    let coverage: Vec<f32> = acc.transmittance.iter().map(|t| 1.0 - t).collect();
    let holes = find_holes(&grid, &coverage, settings.threshold, settings.enclosed_only);

    // Base colors: each cell's own where covered, interpolated in holes.
    let colors: Vec<Vec3> = (0..grid.len()).map(|k| acc.mean_color(k)).collect();
    let base_colors = push_pull(grid.nx, grid.nz, &colors, &coverage);
    let covered: Vec<bool> = coverage.iter().map(|&c| c >= settings.threshold).collect();

    // Fill the holes and a ring around them, where the surface fades into
    // the hole, wherever it is less opaque than the new splats.
    let target = settings.style.opacity;
    let cells: Vec<(usize, usize)> = around(&grid, &holes, RING)
        .into_iter()
        .filter(|&(i, j)| coverage[j * grid.nx + i] < target - 0.02)
        .collect();

    let mut rng = gw_core::sampling::Rng::new(settings.seed);
    let mut surfels = Vec::with_capacity(cells.len());
    let mut fill_colors = Vec::with_capacity(cells.len());
    let mut opacities = Vec::with_capacity(cells.len());
    for &(i, j) in &cells {
        let k = j * grid.nx + i;
        let (position, rotation) = surface_point(&grid, &surface, i, j);
        let offset = Vec2::new(rng.signed(), rng.signed()) * (0.5 * settings.jitter * cell);
        surfels.push(Surfel {
            position: position + rotation * Vec3::new(offset.x, offset.y, 0.0),
            rotation,
            spacing: Vec2::splat(cell),
        });
        // Base color plus a nearby surface cell's detail (its color minus
        // its neighbourhood's average).
        let detail = donor(&grid, &covered, i, j, &mut rng).map_or(Vec3::ZERO, |(di, dj)| {
            let d = dj * grid.nx + di;
            acc.mean_color(d) - neighbourhood_color(&grid, &acc, di, dj)
        });
        let color = (base_colors[k] + detail) * (1.0 + settings.variation * rng.signed());
        fill_colors.push(color);
        // Top the coverage up to the target: in front of or behind what's
        // there, 1 − (1 − c)(1 − α) = target.
        let alpha = 1.0 - (1.0 - target) / (1.0 - coverage[k]).max(1e-6);
        opacities.push(alpha.clamp(0.02, target));
    }
    let mut splats = surfels_to_cloud(&surfels, &fill_colors, &settings.style);
    for (o, &alpha) in splats.opacities.iter_mut().zip(&opacities) {
        *o = logit(alpha.max(0.02));
    }

    // Move the splats from frame coordinates to the frame's local space.
    let center = Vec3::new((x0 + x1) * 0.5, base, (z0 + z1) * 0.5);
    for p in &mut splats.positions {
        *p = (Vec3::from(*p) - center).into();
    }
    Ok(Some(Fill {
        splats,
        frame: Trs {
            translation: rotation * center,
            rotation,
            scale: Vec3::ONE,
        },
        grid: [grid.nx, grid.nz],
        cell,
        holes: holes.len(),
    }))
}

/// The selected splats in the frame's coordinates (`rotation⁻¹ · world`),
/// with their layers' transforms and color adjustments applied.
fn gather(doc: &Document, rotation: Quat) -> Vec<Source> {
    let to_frame = Mat3::from_quat(rotation.inverse());
    let layers: Vec<(glam::Mat4, Mat3, Mat3, f32)> = doc
        .layers()
        .iter()
        .map(|l| {
            let m = l.transform.matrix();
            (
                m,
                to_frame * Mat3::from_mat4(m),
                l.adjust.matrix(),
                l.adjust.opacity,
            )
        })
        .collect();
    let splats = doc.splats();
    doc.selected_indices()
        .into_iter()
        .map(|i| {
            let i = i as usize;
            let (model, linear, color, opacity) = &layers[doc.layer_of()[i] as usize];
            let drawn = splats.gaussian(i);
            let a = *linear * drawn.axes();
            let s = a * a.transpose();
            Source {
                position: to_frame * model.transform_point3(splats.positions[i].into()),
                cov: [s.x_axis.x, s.x_axis.z, s.z_axis.z],
                alpha: drawn.opacity * opacity,
                color: *color * sh_dc_to_rgb(splats.sh_dc[i]),
            }
        })
        .collect()
}

/// A source's in-plane footprint, widened by half a cell so small splats
/// aren't missed between cell centers. The opacity shrinks to keep the total
/// the same, as in 3DGS's own screen-space smoothing.
fn footprint(s: &Source, cell: f32) -> Footprint {
    let eps = (0.5 * cell).powi(2);
    let [a, b, d] = s.cov;
    let det = (a * d - b * b).max(0.0);
    let (a, d) = (a + eps, d + eps);
    let det_wide = a * d - b * b;
    let reach = |v: f32| ((3.0 * v.sqrt() / cell).ceil() as i64).min(MAX_REACH);
    Footprint {
        inv: [d / det_wide, -b / det_wide, a / det_wide],
        reach: [reach(a), reach(d)],
        alpha: s.alpha * (det / det_wide).sqrt(),
    }
}

/// Lays every footprint onto the grid. Splats further than about `band` from
/// the `surface` height at their center count less, and far ones not at all.
fn accumulate(
    grid: &Grid,
    sources: &[Source],
    footprints: &[Footprint],
    surface: &[f32],
    band: f32,
    progress: Span<'_>,
) -> Result<Accumulated, Cancelled> {
    let n = grid.len();
    let mut acc = Accumulated {
        weight: vec![0.0; n],
        height: vec![0.0; n],
        color: vec![Vec3::ZERO; n],
        transmittance: vec![1.0; n],
    };
    for (k, (s, f)) in sources.iter().zip(footprints).enumerate() {
        if k % 65536 == 0 {
            progress.set(k as f32 / sources.len() as f32)?;
        }
        let p = Vec2::new(s.position.x, s.position.z);
        let (ci, cj) = grid.cell_of(p);
        let off = (s.position.y - surface[cj * grid.nx + ci]) / band;
        let alpha = f.alpha * (-0.5 * off * off).exp();
        if alpha < 1e-3 {
            continue;
        }
        let range = |c: usize, reach: i64, len: usize| {
            let lo = (c as i64 - reach).max(0) as usize;
            let hi = ((c as i64 + reach) as usize).min(len - 1);
            lo..=hi
        };
        for j in range(cj, f.reach[1], grid.nz) {
            for i in range(ci, f.reach[0], grid.nx) {
                let d = grid.center(i, j) - p;
                let [a, b, c] = f.inv;
                let q = a * d.x * d.x + 2.0 * b * d.x * d.y + c * d.y * d.y;
                let g = alpha * (-0.5 * q).exp();
                if g < 1e-4 {
                    continue;
                }
                let k = j * grid.nx + i;
                acc.weight[k] += g;
                acc.height[k] += g * s.position.y;
                acc.color[k] += g * s.color;
                acc.transmittance[k] *= 1.0 - g.min(0.99);
            }
        }
    }
    Ok(acc)
}

/// Cells covered less than `threshold`. With `enclosed_only`, holes that
/// reach the grid's edge are left out: that's around the selected area, not
/// a hole in it.
fn find_holes(
    grid: &Grid,
    coverage: &[f32],
    threshold: f32,
    enclosed_only: bool,
) -> Vec<(usize, usize)> {
    let low: Vec<bool> = coverage.iter().map(|&c| c < threshold).collect();
    let mut outside = vec![false; grid.len()];
    if enclosed_only {
        // Flood fill the low cells from the edge.
        let mut queue = VecDeque::new();
        for j in 0..grid.nz {
            for i in 0..grid.nx {
                let edge = i == 0 || j == 0 || i + 1 == grid.nx || j + 1 == grid.nz;
                let k = j * grid.nx + i;
                if edge && low[k] {
                    outside[k] = true;
                    queue.push_back((i, j));
                }
            }
        }
        while let Some((i, j)) = queue.pop_front() {
            let neighbours = [
                (i.wrapping_sub(1), j),
                (i + 1, j),
                (i, j.wrapping_sub(1)),
                (i, j + 1),
            ];
            for (ni, nj) in neighbours {
                // `wrapping_sub` turns -1 into usize::MAX, which this rejects.
                if ni < grid.nx && nj < grid.nz {
                    let k = nj * grid.nx + ni;
                    if low[k] && !outside[k] {
                        outside[k] = true;
                        queue.push_back((ni, nj));
                    }
                }
            }
        }
    }
    let mut holes = Vec::new();
    for j in 0..grid.nz {
        for i in 0..grid.nx {
            let k = j * grid.nx + i;
            if low[k] && !outside[k] {
                holes.push((i, j));
            }
        }
    }
    holes
}

/// `cells` and all cells within `ring` cells of them (in rows and columns,
/// so a square around each), in grid order.
fn around(grid: &Grid, cells: &[(usize, usize)], ring: usize) -> Vec<(usize, usize)> {
    let mut mask = vec![false; grid.len()];
    for &(i, j) in cells {
        for nj in j.saturating_sub(ring)..=(j + ring).min(grid.nz - 1) {
            for ni in i.saturating_sub(ring)..=(i + ring).min(grid.nx - 1) {
                mask[nj * grid.nx + ni] = true;
            }
        }
    }
    (0..grid.len())
        .filter(|&k| mask[k])
        .map(|k| (k % grid.nx, k / grid.nx))
        .collect()
}

/// The surface point at cell (i, j)'s center, and a rotation laying a splat
/// on the surface there (local Z = the surface normal from the height
/// field's slope).
fn surface_point(grid: &Grid, surface: &[f32], i: usize, j: usize) -> (Vec3, Quat) {
    let h = |i: usize, j: usize| surface[j * grid.nx + i];
    // Central differences, one-sided at the edges.
    let slope = |a: f32, b: f32, steps: usize| (b - a) / (steps.max(1) as f32 * grid.cell);
    let (il, ir) = (i.saturating_sub(1), (i + 1).min(grid.nx - 1));
    let (jl, jr) = (j.saturating_sub(1), (j + 1).min(grid.nz - 1));
    let dx = slope(h(il, j), h(ir, j), ir - il);
    let dz = slope(h(i, jl), h(i, jr), jr - jl);
    let normal = Vec3::new(-dx, 1.0, -dz).normalize();
    let tangent = Vec3::new(1.0, dx, 0.0).normalize();
    let tangent = (tangent - normal * tangent.dot(normal)).normalize();
    let rotation = Quat::from_mat3(&Mat3::from_cols(tangent, normal.cross(tangent), normal));
    let c = grid.center(i, j);
    (Vec3::new(c.x, h(i, j), c.y), rotation)
}

/// A random covered cell near (i, j): searched in a small radius first,
/// which grows until one is found.
fn donor(
    grid: &Grid,
    covered: &[bool],
    i: usize,
    j: usize,
    rng: &mut gw_core::sampling::Rng,
) -> Option<(usize, usize)> {
    let mut radius = 2.0f32;
    let max_radius = grid.nx.max(grid.nz) as f32;
    while radius <= max_radius * 2.0 {
        for _ in 0..12 {
            let d = Vec2::new(rng.signed(), rng.signed()) * radius;
            let (di, dj) = (i as i64 + d.x.round() as i64, j as i64 + d.y.round() as i64);
            if di >= 0 && dj >= 0 && (di as usize) < grid.nx && (dj as usize) < grid.nz {
                let (di, dj) = (di as usize, dj as usize);
                if covered[dj * grid.nx + di] {
                    return Some((di, dj));
                }
            }
        }
        radius *= 2.0;
    }
    None
}

/// Weighted average color of the 5 × 5 cells around (i, j).
fn neighbourhood_color(grid: &Grid, acc: &Accumulated, i: usize, j: usize) -> Vec3 {
    let (mut sum, mut weight) = (Vec3::ZERO, 0.0);
    for nj in j.saturating_sub(2)..=(j + 2).min(grid.nz - 1) {
        for ni in i.saturating_sub(2)..=(i + 2).min(grid.nx - 1) {
            let k = nj * grid.nx + ni;
            sum += acc.color[k];
            weight += acc.weight[k];
        }
    }
    sum / weight.max(1e-12)
}

/// Fills in values where `weights` (0..1) are low, smoothly from the cells
/// around: push-pull interpolation (Gortler et al., "The Lumigraph", 1996).
/// Weighted averages (and average weights) are pushed down a pyramid of
/// grids of half the size,
/// then pulled back up: each cell keeps its own value as far as its weight
/// says, and takes the (bilinearly interpolated) coarser value for the rest.
///
/// It's generic over the value type (`T` is `f32` or `Vec3` here): anything
/// that can be added and scaled by an `f32`, which the `where` clause states.
fn push_pull<T>(nx: usize, nz: usize, values: &[T], weights: &[f32]) -> Vec<T>
where
    T: Copy + Default + Add<Output = T> + Mul<f32, Output = T>,
{
    let w: Vec<f32> = weights.iter().map(|w| w.clamp(0.0, 1.0)).collect();
    if (nx <= 1 && nz <= 1) || w.iter().all(|&w| w >= 1.0) {
        return values.to_vec();
    }
    let (cx, cz) = (nx.div_ceil(2), nz.div_ceil(2));
    let mut coarse_w = vec![0.0; cx * cz];
    let mut count = vec![0.0f32; cx * cz];
    let mut coarse_v = vec![T::default(); cx * cz];
    for j in 0..nz {
        for i in 0..nx {
            let (k, c) = (j * nx + i, (j / 2) * cx + i / 2);
            coarse_w[c] += w[k];
            count[c] += 1.0;
            coarse_v[c] = coarse_v[c] + values[k] * w[k];
        }
    }
    for (v, &w) in coarse_v.iter_mut().zip(&coarse_w) {
        if w > 0.0 {
            *v = *v * (1.0 / w);
        }
    }
    // A coarse cell is as sure as its cells on average. (Summing, as for
    // sparse samples, would let a region of faint coverage, say floaters
    // over a hole, add up to a confident value.)
    let confidence: Vec<f32> = coarse_w.iter().zip(&count).map(|(w, n)| w / n).collect();
    let coarse = push_pull(cx, cz, &coarse_v, &confidence);

    let sample = |x: f32, z: f32| {
        let x = x.clamp(0.0, (cx - 1) as f32);
        let z = z.clamp(0.0, (cz - 1) as f32);
        let (x0, z0) = (x.floor() as usize, z.floor() as usize);
        let (x1, z1) = ((x0 + 1).min(cx - 1), (z0 + 1).min(cz - 1));
        let (fx, fz) = (x - x0 as f32, z - z0 as f32);
        let at = |i: usize, j: usize| coarse[j * cx + i];
        (at(x0, z0) * (1.0 - fx) + at(x1, z0) * fx) * (1.0 - fz)
            + (at(x0, z1) * (1.0 - fx) + at(x1, z1) * fx) * fz
    };
    let mut out = Vec::with_capacity(nx * nz);
    for j in 0..nz {
        for i in 0..nx {
            let k = j * nx + i;
            // Fine cell centers in coarse cell coordinates.
            let c = sample((i as f32 + 0.5) / 2.0 - 0.5, (j as f32 + 0.5) / 2.0 - 0.5);
            out.push(values[k] * w[k] + c * (1.0 - w[k]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use gw_core::encoding::rgb_to_sh_dc;
    use gw_core::{Edit, History, Named, SelectionMode, Splats};

    use super::*;

    #[test]
    fn push_pull_interpolates_smoothly() {
        // A ramp with a missing square in the middle.
        let (nx, nz) = (16, 16);
        let values: Vec<f32> = (0..nx * nz).map(|k| (k % nx) as f32).collect();
        let weights: Vec<f32> = (0..nx * nz)
            .map(|k| {
                let (i, j) = (k % nx, k / nx);
                if (6..10).contains(&i) && (6..10).contains(&j) {
                    0.0
                } else {
                    1.0
                }
            })
            .collect();
        let mut broken = values.clone();
        for (v, &w) in broken.iter_mut().zip(&weights) {
            if w == 0.0 {
                *v = 100.0;
            }
        }
        let filled = push_pull(nx, nz, &broken, &weights);
        for k in 0..nx * nz {
            assert!((filled[k] - values[k]).abs() < 1.5, "{k}: {}", filled[k]);
        }
    }

    /// Flat splats `spacing` apart on `height(x, z)` over [-1, 1]², except
    /// where `gap(x, z)`, plus floaters high above. All selected.
    fn surface_doc(
        spacing: f32,
        height: impl Fn(f32, f32) -> f32,
        gap: impl Fn(f32, f32) -> bool,
    ) -> Document {
        let mut cloud = SplatCloud::with_capacity(0, 0);
        let n = (2.0 / spacing) as usize;
        let mut push = |p: Vec3, sigma: f32, color: Vec3| {
            cloud.positions.push(p.into());
            cloud
                .scales
                .push([sigma.ln(), (sigma * 0.1).ln(), sigma.ln()]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(logit(0.9));
            cloud.sh_dc.push(rgb_to_sh_dc(color));
        };
        for j in 0..n {
            for i in 0..n {
                let (x, z) = (
                    -1.0 + (i as f32 + 0.5) * spacing,
                    -1.0 + (j as f32 + 0.5) * spacing,
                );
                if !gap(x, z) {
                    // A checkerboard of two greens: texture to copy.
                    let color = if (i + j) % 2 == 0 {
                        Vec3::new(0.2, 0.6, 0.2)
                    } else {
                        Vec3::new(0.3, 0.5, 0.2)
                    };
                    push(Vec3::new(x, height(x, z), z), spacing * 0.7, color);
                }
            }
        }
        // Floaters: big, faint, far above the surface, also over the hole.
        for k in 0..30 {
            let x = (k as f32 * 0.37) % 1.6 - 0.8;
            push(Vec3::new(x, 1.5, x * 0.5), 0.2, Vec3::ONE);
        }
        all_selected(cloud)
    }

    fn all_selected(cloud: SplatCloud) -> Document {
        let mut doc = Document::new(cloud, "surface");
        let all = Edit::Select {
            splats: Splats::All,
            mode: SelectionMode::Set,
        };
        let all = Named::new("Select All", all, &doc);
        assert!(History::default().apply(&mut doc, all).unwrap());
        doc
    }

    fn world_positions(fill: &Fill) -> Vec<Vec3> {
        let m = fill.frame.matrix();
        fill.splats
            .positions
            .iter()
            .map(|&p| m.transform_point3(p.into()))
            .collect()
    }

    fn settings(cell: f32) -> FillSettings {
        FillSettings {
            cell,
            jitter: 0.0,
            ..FillSettings::default()
        }
    }

    #[test]
    fn fills_an_enclosed_hole_on_the_surface() {
        let in_hole = |x: f32, z: f32| x * x + z * z < 0.3 * 0.3;
        let doc = surface_doc(0.04, |_, _| 0.0, in_hole);
        let fill = fill_holes(&doc, Quat::IDENTITY, &settings(0.04)).unwrap();
        // About the hole's area in cells.
        let expected = std::f32::consts::PI * 0.09 / (0.04 * 0.04);
        let n = fill.holes as f32;
        assert!((n - expected).abs() < expected * 0.35, "{n} vs {expected}");
        for p in world_positions(&fill) {
            assert!(p.y.abs() < 0.01, "{p}");
            // Holes plus the ring around them, where the surface fades.
            assert!(p.x * p.x + p.z * p.z < 0.42 * 0.42, "{p}");
        }
        // Colors come from the surface, not the white floaters.
        for &dc in &fill.splats.sh_dc {
            let c = sh_dc_to_rgb(dc);
            assert!(c.y > 0.4 && c.y < 0.7 && c.x < 0.4, "{c}");
        }
    }

    /// A hole is filled from what's seen around it: splats widened and
    /// dimmed by their Mip-Splatting filter, and unturned where the file's
    /// rotation isn't one.
    #[test]
    fn splats_are_read_as_drawn() {
        let mut cloud = SplatCloud::with_capacity(1, 0);
        cloud.positions.push([0.0; 3]);
        cloud.scales.push([0.0; 3]);
        cloud.rotations.push([0.0; 4]);
        cloud.opacities.push(0.0);
        cloud.sh_dc.push([0.0; 3]);
        cloud.filter_3d = Some(vec![1.0]);
        let sources = gather(&all_selected(cloud), Quat::IDENTITY);
        let Source { cov, alpha, .. } = &sources[0];
        // Both variances 1 + 1, and the opacity spread over √2³ the volume.
        for (got, want) in cov.iter().zip([2.0, 0.0, 2.0]) {
            assert!((got - want).abs() < 1e-5, "{cov:?}");
        }
        assert!((alpha - 0.5 / 8f32.sqrt()).abs() < 1e-5, "{alpha}");
    }

    #[test]
    fn follows_a_slope_and_turns_splats_to_it() {
        let slope = 0.3;
        let doc = surface_doc(
            0.04,
            |x, _| slope * x,
            |x, z| x.abs() < 0.2 && z.abs() < 0.2,
        );
        let fill = fill_holes(&doc, Quat::IDENTITY, &settings(0.04)).unwrap();
        assert!(fill.holes > 20);
        let expected_normal = Vec3::new(-slope, 1.0, 0.0).normalize();
        for (p, r) in world_positions(&fill).iter().zip(&fill.splats.rotations) {
            assert!((p.y - slope * p.x).abs() < 0.02, "{p}");
            let [w, x, y, z] = *r;
            let n = fill.frame.rotation * Quat::from_xyzw(x, y, z, w) * Vec3::Z;
            assert!(n.dot(expected_normal) > 0.99, "{n}");
        }
    }

    #[test]
    fn gaps_reaching_the_edge_are_filled_only_when_asked() {
        // A strip across the whole patch: it reaches the edges, so it is
        // not a hole enclosed by surface.
        let doc = surface_doc(0.04, |_, _| 0.0, |x, _| x > 0.2 && x < 0.6);
        let enclosed = fill_holes(&doc, Quat::IDENTITY, &settings(0.04)).unwrap();
        assert_eq!(enclosed.holes, 0);
        let all = fill_holes(
            &doc,
            Quat::IDENTITY,
            &FillSettings {
                enclosed_only: false,
                ..settings(0.04)
            },
        )
        .unwrap();
        // About 0.4 × 2 in cells.
        assert!(all.holes > 400, "{}", all.holes);
    }

    /// `cargo test --release -p gw-plugin-fill large_fill -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn large_fill_timing() {
        let doc = surface_doc(
            0.002,
            |x, z| 0.05 * (x * 3.0).sin() * z,
            |x, z| (x - 0.3).powi(2) + z * z < 0.04,
        );
        let start = std::time::Instant::now();
        let fill = fill_holes(&doc, Quat::IDENTITY, &settings(0.003)).unwrap();
        eprintln!(
            "{} splats: {} holes on {:?} in {:?}",
            doc.splats().len(),
            fill.holes,
            fill.grid,
            start.elapsed()
        );
    }

    #[test]
    fn a_cancelled_fill_stops_and_reports_progress_otherwise() {
        let doc = surface_doc(0.04, |_, _| 0.0, |x, z| x * x + z * z < 0.04);
        let source = FillSource::gather(&doc, Quat::IDENTITY).unwrap();
        let progress = Progress::default();
        assert!(source.fill(&settings(0.04), &progress).unwrap().is_some());
        assert!(progress.fraction() >= 0.9);
        progress.cancel();
        assert_eq!(
            source.fill(&settings(0.04), &progress).err(),
            Some(Cancelled)
        );
    }

    #[test]
    fn nothing_selected_fills_nothing() {
        let doc = Document::new(SplatCloud::default(), "empty");
        assert!(fill_holes(&doc, Quat::IDENTITY, &FillSettings::default()).is_none());
    }
}
