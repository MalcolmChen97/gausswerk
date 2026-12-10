//! Vertex colors: what the splats look like at each vertex, seen from
//! outside along its normal.

use glam::Vec3;
use gw_core::parallel::for_each_chunk;
use gw_core::progress::{Cancelled, Span};

use super::Blob;
use super::field::Grid;
use super::surface::neighbours;

/// Blobs are listed in buckets of this many cells per side, so each vertex
/// only looks at the blobs nearby.
const BUCKET: usize = 2;
/// A vertex is seen from this many cells in front of it (splats further out
/// are floaters),
const FRONT: f32 = 3.0;
/// down to this many cells behind it.
const BEHIND: f32 = 3.0;
/// The view's footprint (standard deviation, in cells): like a pixel, it
/// averages the splats over about a cell.
const PIXEL: f32 = 0.3;

/// Each vertex's color in display space (0..1): the splats around it,
/// composited front to back along the vertex normal as a renderer would
/// draw them, so splats under the surface hardly count. Also each vertex's
/// share (0..1) of that coming from meshed splats rather than blockers.
/// Vertices no splat covers take their neighbours' colors and shares.
pub(super) fn vertex_colors(
    positions: &[Vec3],
    normals: &[Vec3],
    indices: &[u32],
    blobs: &[Blob],
    ids: &[u32],
    grid: &Grid,
    progress: Span,
) -> Result<(Vec<Vec3>, Vec<f32>), Cancelled> {
    let size = grid.cell * BUCKET as f32;
    let dims = grid.n.map(|n| n.div_ceil(BUCKET).max(1));
    let bucket_of = |p: Vec3| -> [usize; 3] {
        std::array::from_fn(|a| {
            (((p[a] - grid.origin[a]) / size).floor().max(0.0) as usize).min(dims[a] - 1)
        })
    };
    let index = |c: [usize; 3]| (c[2] * dims[1] + c[1]) * dims[0] + c[0];
    // Blobs listed per bucket they reach into, as a compressed list.
    let each_bucket = |b: &Blob, f: &mut dyn FnMut(usize)| {
        let half = b.reach(grid.cell);
        let (lo, hi) = (bucket_of(b.center - half), bucket_of(b.center + half));
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    f(index([x, y, z]));
                }
            }
        }
    };
    let mut start = vec![0usize; dims.iter().product::<usize>() + 1];
    for &i in ids {
        each_bucket(&blobs[i as usize], &mut |k| start[k + 1] += 1);
    }
    for k in 0..start.len() - 1 {
        start[k + 1] += start[k];
    }
    let mut fill = start.clone();
    let mut list = vec![0u32; start[start.len() - 1]];
    for &i in ids {
        each_bucket(&blobs[i as usize], &mut |k| {
            list[fill[k]] = i;
            fill[k] += 1;
        });
    }
    drop(fill);
    progress.set(0.2)?;

    let cell = grid.cell;
    let pixel = (PIXEL * cell).powi(2);
    // Per vertex: the composited color and meshed share, or `None` if
    // hardly any splat covers it.
    let mut colors: Vec<Option<(Vec3, f32)>> = vec![None; positions.len()];
    for_each_chunk(&mut colors, progress.span(0.2, 0.9), |first, out| {
        let mut near: Vec<u32> = Vec::new();
        let mut layers: Vec<(f32, f32, Vec3, bool)> = Vec::new();
        for (k, out) in out.iter_mut().enumerate() {
            let (v, n) = (positions[first + k], normals[first + k]);
            if n == Vec3::ZERO {
                continue;
            }
            // The blobs listed in the buckets along the view.
            near.clear();
            let mut last = usize::MAX;
            for step in -3..=3 {
                let b = index(bucket_of(v + n * (step as f32 * cell)));
                if b != last {
                    near.extend_from_slice(&list[start[b]..start[b + 1]]);
                    last = b;
                }
            }
            near.sort_unstable();
            near.dedup();

            // Each blob's footprint in the view: its Gaussian projected
            // along the normal onto the plane through the vertex.
            let (u, w) = n.any_orthonormal_pair();
            layers.clear();
            for &i in &near {
                let b = &blobs[i as usize];
                let d = b.center - v;
                let h = d.dot(n);
                if h > FRONT * cell || h < -BEHIND * cell {
                    continue;
                }
                let cov = b.widened(0.0);
                let su = cov * u;
                let sw = cov * w;
                let (a, bb, c) = (u.dot(su), u.dot(sw), w.dot(sw));
                let own = (a * c - bb * bb).max(0.0);
                // Widened to the pixel, but dimmed so the splat's total
                // stays the same (as the Mip-Splatting 2D filter does): a
                // thin dark seam or bright blade covering a tenth of the
                // pixel counts a tenth, not as if it filled it.
                let (a, c) = (a + pixel, c + pixel);
                let det = a * c - bb * bb;
                if det <= 0.0 {
                    continue;
                }
                let (tu, tw) = (d.dot(u), d.dot(w));
                let q = (c * tu * tu - 2.0 * bb * tu * tw + a * tw * tw) / det;
                let alpha = (b.alpha * (own / det).sqrt() * (-0.5 * q).exp()).min(0.99);
                if alpha > 1.0 / 255.0 {
                    layers.push((h, alpha, b.color, b.meshed));
                }
            }
            // Front to back, as seen from outside.
            layers.sort_unstable_by(|x, y| y.0.total_cmp(&x.0));
            let (mut color, mut through, mut meshed) = (Vec3::ZERO, 1.0f32, 0.0f32);
            for &(_, alpha, c, is_meshed) in &layers {
                let weight = alpha * through;
                color += c * weight;
                if is_meshed {
                    meshed += weight;
                }
                through *= 1.0 - alpha;
                if through < 0.004 {
                    break;
                }
            }
            let covered = 1.0 - through;
            if covered > 0.05 {
                *out = Some((color / covered, meshed / covered));
            }
        }
    })?;

    // Spread colors into vertices no splat covers.
    let (start, list) = neighbours(positions.len(), indices);
    for _ in 0..64 {
        let missing: Vec<usize> = (0..positions.len())
            .filter(|&i| colors[i].is_none())
            .collect();
        if missing.is_empty() {
            break;
        }
        let mut changed = false;
        for i in missing {
            let around: Vec<(Vec3, f32)> = list[start[i]..start[i + 1]]
                .iter()
                .filter_map(|&j| colors[j as usize])
                .collect();
            if !around.is_empty() {
                let n = around.len() as f32;
                let color = around.iter().map(|a| a.0).sum::<Vec3>() / n;
                let meshed = around.iter().map(|a| a.1).sum::<f32>() / n;
                colors[i] = Some((color, meshed));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Ok(colors
        .into_iter()
        .map(|c| {
            let (color, meshed) = c.unwrap_or((Vec3::splat(0.5), 0.5));
            (color.clamp(Vec3::ZERO, Vec3::ONE), meshed)
        })
        .unzip())
}
