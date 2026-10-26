//! Clustering for SOG's codebooks (256 values) and SH palette (up to 65536
//! sets of coefficients).

use gw_core::meshing::parallel::parallel;

/// Entries in a codebook.
pub const CODEBOOK: usize = 256;

/// Histogram bins [`quantize_1d`] clusters instead of the values themselves.
const BINS: usize = 1 << 14;

/// Lloyd iterations for the SH palette.
const ITERATIONS: usize = 10;

/// Lloyd iterations for codebooks: cheap, as they run on histogram bins.
const ITERATIONS_1D: usize = 100;

/// Splits `values` into chunks for threads to share.
const CHUNK: usize = 1 << 14;

/// Clusters `values` into a codebook of [`CODEBOOK`] sorted values (1D
/// k-means). Returns the codebook and each value's index in it.
///
/// The values are first binned into a fine histogram, and the clustering runs
/// on the bins' means: as good for a 256-entry codebook, and fast for tens of
/// millions of values. Bins weigh √count rather than count, so sparse tails
/// (big or tiny scales, saturated colors) get more entries than plain k-means
/// gives them: on a 20M-splat scene, the 99th-percentile scale error fell
/// from 0.6 to 0.15 (log units) for a slightly worse median.
pub fn quantize_1d(values: &[f32]) -> (Vec<f32>, Vec<u8>) {
    let (lo, hi) = values
        .iter()
        .filter(|v| v.is_finite())
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
    if lo >= hi {
        let v = if lo.is_finite() { lo } else { 0.0 };
        return (vec![v; CODEBOOK], vec![0; values.len()]);
    }
    let scale = BINS as f32 / (hi - lo);
    // `as usize` saturates: NaN and values below `lo` land in bin 0.
    let bin = |v: f32| (((v - lo) * scale) as usize).min(BINS - 1);
    let mut counts = vec![0f64; BINS];
    let mut sums = vec![0f64; BINS];
    for &v in values {
        let b = bin(v);
        counts[b] += 1.0;
        // `clamp` keeps NaN, which would poison the bin's mean.
        sums[b] += if v.is_nan() { lo } else { v.clamp(lo, hi) } as f64;
    }
    // Occupied bins: (mean, weight), in increasing order.
    let bins: Vec<(f64, f64)> = (0..BINS)
        .filter(|&b| counts[b] > 0.0)
        .map(|b| (sums[b] / counts[b], counts[b].sqrt()))
        .collect();

    let mut centroids = if bins.len() <= CODEBOOK {
        bins.iter().map(|&(mean, _)| mean).collect()
    } else {
        // Start at equal-weight quantiles, then refine.
        let total: f64 = bins.iter().map(|b| b.1).sum();
        let mut centroids = Vec::with_capacity(CODEBOOK);
        let mut seen = 0.0;
        let mut bins_iter = bins.iter();
        for j in 0..CODEBOOK {
            let target = (j as f64 + 0.5) / CODEBOOK as f64 * total;
            let mut mean = centroids.last().copied().unwrap_or(bins[0].0);
            while seen < target {
                let Some(&(m, weight)) = bins_iter.next() else {
                    break;
                };
                seen += weight;
                mean = m;
            }
            centroids.push(mean);
        }
        for _ in 0..ITERATIONS_1D {
            let mut sum = vec![0f64; centroids.len()];
            let mut weight = vec![0f64; centroids.len()];
            for_each_nearest(&bins, &centroids, |(mean, w), k| {
                sum[k] += mean * w;
                weight[k] += w;
            });
            let mut moved = false;
            for k in 0..centroids.len() {
                if weight[k] > 0.0 {
                    let c = sum[k] / weight[k];
                    moved |= c != centroids[k];
                    centroids[k] = c;
                }
            }
            if !moved {
                break;
            }
        }
        centroids
    };
    centroids.sort_by(f64::total_cmp);

    // Every value in a bin gets the bin's label: off by at most a bin's width.
    let mut bin_labels = vec![0u8; BINS];
    let mut occupied = (0..BINS).filter(|&b| counts[b] > 0.0);
    for_each_nearest(&bins, &centroids, |_, k| {
        bin_labels[occupied.next().unwrap()] = k as u8;
    });
    let labels = values.iter().map(|&v| bin_labels[bin(v)]).collect();

    let mut codebook: Vec<f32> = centroids.iter().map(|&c| c as f32).collect();
    // Readers expect all 256 entries.
    codebook.resize(CODEBOOK, *codebook.last().unwrap());
    (codebook, labels)
}

/// Calls `f(bin, k)` for each of `bins` (in increasing order) with the index
/// of its nearest centroid among `centroids` (sorted, or nearly: the
/// boundaries between neighbours decide).
fn for_each_nearest(bins: &[(f64, f64)], centroids: &[f64], mut f: impl FnMut((f64, f64), usize)) {
    let mut k = 0;
    for &bin in bins {
        while k + 1 < centroids.len() && (centroids[k] + centroids[k + 1]) / 2.0 < bin.0 {
            k += 1;
        }
        f(bin, k);
    }
}

fn distance(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

fn nearest(point: &[f32], centroids: &[f32], dim: usize) -> usize {
    let mut best = (f32::INFINITY, 0);
    for (k, c) in centroids.chunks_exact(dim).enumerate() {
        let d = distance(point, c);
        if d < best.0 {
            best = (d, k);
        }
    }
    best.1
}

/// Lloyd's k-means of `points` (`dim` floats each) into `k` centroids,
/// starting from points spread through the list. Returns the centroids and
/// each point's label. Single-threaded: [`cluster`] runs several at once.
fn kmeans(points: &[f32], dim: usize, k: usize) -> (Vec<f32>, Vec<u32>) {
    let n = points.len() / dim;
    let k = k.min(n).max(1);
    let mut centroids: Vec<f32> = (0..k)
        .flat_map(|j| {
            let i = j * n / k;
            points[i * dim..(i + 1) * dim].iter().copied()
        })
        .collect();
    let mut labels = vec![0u32; n];
    for iteration in 0..ITERATIONS {
        let mut changed = false;
        for (i, p) in points.chunks_exact(dim).enumerate() {
            let label = nearest(p, &centroids, dim) as u32;
            changed |= label != labels[i];
            labels[i] = label;
        }
        if !changed && iteration > 0 {
            break;
        }
        update(points, dim, &labels, &mut centroids);
    }
    (centroids, labels)
}

/// Moves each centroid to the mean of its points (empty ones stay).
fn update(points: &[f32], dim: usize, labels: &[u32], centroids: &mut [f32]) {
    let k = centroids.len() / dim;
    let mut sums = vec![0f64; k * dim];
    let mut counts = vec![0u32; k];
    for (p, &label) in points.chunks_exact(dim).zip(labels) {
        let l = label as usize;
        counts[l] += 1;
        for (s, &v) in sums[l * dim..(l + 1) * dim].iter_mut().zip(p) {
            *s += v as f64;
        }
    }
    for l in 0..k {
        if counts[l] > 0 {
            for d in 0..dim {
                centroids[l * dim + d] = (sums[l * dim + d] / counts[l] as f64) as f32;
            }
        }
    }
}

/// Clusters `points` (`dim` floats each) into at most `k` centroids.
/// Returns the centroids (`dim` floats each) and each point's label.
///
/// Plain k-means with 65536 centroids compares every point with every
/// centroid: far too slow for millions of splats on a CPU. This splits
/// instead: √k coarse clusters, then each coarse cluster's points into its
/// share of `k` (split again while that's over [`LEAF`]), so each point
/// meets a few hundred centroids. (3M splats with SH degree 1: 2.3 s; 9 s
/// with two levels only, one big coarse cluster taking most of it on one
/// thread.)
pub fn cluster(points: &[f32], dim: usize, k: usize) -> (Vec<f32>, Vec<u32>) {
    split(points, dim, k, true)
}

/// [`cluster`] runs plain k-means for at most this many centroids.
const LEAF: usize = 256;

/// Runs `work` on each item, over threads if `threaded` (the top level of
/// [`split`]; the levels below already run on those threads).
fn each<T: Send>(items: &mut [T], threaded: bool, work: impl Fn(&mut T) + Sync) {
    if threaded {
        let _ = parallel(items, |item| {
            work(item);
            Ok(())
        });
    } else {
        items.iter_mut().for_each(work);
    }
}

fn split(points: &[f32], dim: usize, k: usize, threaded: bool) -> (Vec<f32>, Vec<u32>) {
    let n = points.len() / dim;
    if n <= k {
        return (points.to_vec(), (0..n as u32).collect());
    }
    if k <= LEAF {
        return kmeans(points, dim, k);
    }
    let coarse_k = (k as f64).sqrt().ceil() as usize;
    // The coarse clusters only need to split the points roughly: learn them
    // from an evenly spread sample.
    let sample_n = n.min(coarse_k * 256);
    let sample: Vec<f32> = (0..sample_n)
        .flat_map(|j| {
            let i = j * n / sample_n;
            points[i * dim..(i + 1) * dim].iter().copied()
        })
        .collect();
    let (coarse, _) = kmeans(&sample, dim, coarse_k);
    let coarse_k = coarse.len() / dim;

    let mut coarse_labels = vec![0u32; n];
    let mut chunks: Vec<(usize, &mut [u32])> = coarse_labels
        .chunks_mut(CHUNK)
        .enumerate()
        .map(|(c, labels)| (c * CHUNK, labels))
        .collect();
    each(&mut chunks, threaded, |(start, labels)| {
        for (j, label) in labels.iter_mut().enumerate() {
            let i = *start + j;
            *label = nearest(&points[i * dim..(i + 1) * dim], &coarse, dim) as u32;
        }
    });

    let mut members: Vec<Vec<u32>> = vec![Vec::new(); coarse_k];
    for (i, &label) in coarse_labels.iter().enumerate() {
        members[label as usize].push(i as u32);
    }
    members.retain(|m| !m.is_empty());
    if members.len() < 2 {
        // All alike (e.g. many identical SH sets): splitting again would
        // see the same points and `k`.
        return kmeans(points, dim, k);
    }
    // Each group gets one centroid plus its share of the rest, so the total
    // stays within `k`.
    let spare = k - members.len();
    struct Group {
        members: Vec<u32>,
        k: usize,
        centroids: Vec<f32>,
        labels: Vec<u32>,
    }
    let mut groups: Vec<Group> = members
        .into_iter()
        .map(|members| Group {
            k: 1 + spare * members.len() / n,
            members,
            centroids: Vec::new(),
            labels: Vec::new(),
        })
        .collect();
    // Biggest first, so no thread is left with a big group at the end.
    groups.sort_by_key(|g| std::cmp::Reverse(g.members.len() * g.k));
    each(&mut groups, threaded, |g| {
        let gathered: Vec<f32> = g
            .members
            .iter()
            .flat_map(|&i| {
                points[i as usize * dim..(i as usize + 1) * dim]
                    .iter()
                    .copied()
            })
            .collect();
        (g.centroids, g.labels) = split(&gathered, dim, g.k, false);
    });

    let mut centroids = Vec::with_capacity(k * dim);
    let mut labels = vec![0u32; n];
    for g in &groups {
        let offset = (centroids.len() / dim) as u32;
        centroids.extend_from_slice(&g.centroids);
        for (&i, &label) in g.members.iter().zip(&g.labels) {
            labels[i as usize] = offset + label;
        }
    }
    (centroids, labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_1d_keeps_few_values_exact() {
        let values = [0.5, -1.0, 0.5, 2.0, -1.0];
        let (codebook, labels) = quantize_1d(&values);
        assert_eq!(codebook.len(), CODEBOOK);
        for (&v, &l) in values.iter().zip(&labels) {
            assert!((codebook[l as usize] - v).abs() < 1e-3, "{v}");
        }
    }

    #[test]
    fn quantize_1d_error_is_small() {
        // Two clumps and a tail, like log scales.
        let values: Vec<f32> = (0..100_000)
            .map(|i| {
                let t = (i as f32 * 0.618_034).fract();
                match i % 3 {
                    0 => -5.0 + t * 0.2,
                    1 => -2.0 + t,
                    _ => -12.0 + t * 14.0,
                }
            })
            .collect();
        let (codebook, labels) = quantize_1d(&values);
        assert!(codebook.windows(2).all(|w| w[0] <= w[1]));
        let worst = values
            .iter()
            .zip(&labels)
            .map(|(&v, &l)| (codebook[l as usize] - v).abs())
            .fold(0f32, f32::max);
        assert!(worst < 0.1, "worst error {worst}");
    }

    #[test]
    fn cluster_stays_within_k_and_finds_clusters() {
        let dim = 4;
        // 64 well-separated clusters of 50 points each.
        let points: Vec<f32> = (0..64 * 50)
            .flat_map(|i| {
                let c = (i % 64) as f32;
                let jitter = (i as f32 * 0.618_034).fract() * 0.01;
                [c, c * 2.0, -c, jitter]
            })
            .collect();
        let (centroids, labels) = cluster(&points, dim, 256);
        assert!(centroids.len() / dim <= 256);
        let worst = points
            .chunks_exact(dim)
            .zip(&labels)
            .map(|(p, &l)| distance(p, &centroids[l as usize * dim..(l as usize + 1) * dim]))
            .fold(0f32, f32::max);
        assert!(worst < 1e-3, "worst squared error {worst}");
    }
}
