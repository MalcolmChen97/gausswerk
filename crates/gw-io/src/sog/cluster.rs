//! Clustering for SOG's codebooks (256 values) and SH palette (up to 65536
//! sets of coefficients).

use gw_core::meshing::parallel::parallel;

/// Entries in a codebook.
pub const CODEBOOK: usize = 256;

/// Histogram bins [`quantize_1d`] clusters instead of the values themselves.
const BINS: usize = 1 << 14;

/// Lloyd iterations for the SH palette.
const ITERATIONS: usize = 10;

/// Splits `values` into chunks for threads to share.
const CHUNK: usize = 1 << 14;

/// Clusters `values` into a codebook of [`CODEBOOK`] sorted values (1D
/// k-means). Returns the codebook and each value's index in it.
///
/// The values are first binned into a fine histogram, and the clustering runs
/// on the bins' means, exactly ([`optimal_runs`]): as good for a 256-entry
/// codebook, and fast for tens of millions of values. Bins weigh √count
/// rather than count, so sparse tails (big or tiny scales, saturated colors)
/// get more entries than plain k-means gives them: on a 20M-splat scene,
/// scale errors (log units) are 0.03 at the median and 0.06 / 0.12 at the
/// 99th / 99.9th percentiles; splat-transform's file has 0.014, 0.21 and
/// 1.8. (Lloyd iterations instead of the exact solution could leave a value
/// shared by 1% of the splats far from every entry.)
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
    let occupied: Vec<usize> = (0..BINS).filter(|&b| counts[b] > 0.0).collect();
    let bins: Vec<(f64, f64)> = occupied
        .iter()
        .map(|&b| (sums[b] / counts[b], counts[b].sqrt()))
        .collect();

    let (centroids, runs) = if bins.len() <= CODEBOOK {
        let means = bins.iter().map(|b| b.0).collect();
        (means, (0..bins.len()).map(|r| r as u8).collect())
    } else {
        optimal_runs(&bins, CODEBOOK)
    };
    // Every value in a bin gets the bin's label: off by at most a bin's width.
    let mut bin_labels = vec![0u8; BINS];
    for (&b, &run) in occupied.iter().zip(&runs) {
        bin_labels[b] = run;
    }
    let labels = values.iter().map(|&v| bin_labels[bin(v)]).collect();

    let mut codebook: Vec<f32> = centroids.iter().map(|&c| c as f32).collect();
    // Readers expect all 256 entries.
    codebook.resize(CODEBOOK, *codebook.last().unwrap());
    (codebook, labels)
}

/// Splits `bins` ((mean, weight), in increasing order of mean) into `k`
/// runs of neighbouring bins with the least weighted sum of squared
/// distances to the runs' means: exact 1D k-means, by dynamic programming.
/// Returns the runs' means and each bin's run.
///
/// The best split of bins `0..=j` into `m + 1` runs takes the best over
/// where the last run starts. That start never moves left as `j` grows, so
/// each row is filled by divide and conquer (solve the middle `j`, then each
/// half within the starts left to it): O(n log n) per row instead of O(n²).
fn optimal_runs(bins: &[(f64, f64)], k: usize) -> (Vec<f64>, Vec<u8>) {
    let n = bins.len();
    // Prefix sums of weight, weight · mean and weight · mean².
    let mut sums = vec![[0f64; 3]; n + 1];
    for (j, &(x, w)) in bins.iter().enumerate() {
        let s = sums[j];
        sums[j + 1] = [s[0] + w, s[1] + w * x, s[2] + w * x * x];
    }
    let run = |a: usize, b: usize| {
        let [w, wx, wxx] = [0, 1, 2].map(|c| sums[b + 1][c] - sums[a][c]);
        (wxx - wx * wx / w).max(0.0)
    };
    let mean = |a: usize, b: usize| (sums[b + 1][1] - sums[a][1]) / (sums[b + 1][0] - sums[a][0]);

    // `cost[j]`: the best split of bins `0..=j` into the current number of runs.
    let mut cost: Vec<f64> = (0..n).map(|j| run(0, j)).collect();
    // `starts[m][j]`: where the last run starts in the best split of `0..=j`
    // into `m + 1` runs.
    let mut starts = vec![vec![0u32; n]; k];
    for (m, row) in starts.iter_mut().enumerate().skip(1) {
        let mut next = vec![f64::INFINITY; n];
        // (j range, start range), as an explicit stack rather than recursion.
        let mut stack = vec![(m, n - 1, m, n - 1)];
        while let Some((j_lo, j_hi, s_lo, s_hi)) = stack.pop() {
            let j = (j_lo + j_hi) / 2;
            let mut best = (f64::INFINITY, s_lo);
            for s in s_lo..=s_hi.min(j) {
                let c = cost[s - 1] + run(s, j);
                if c < best.0 {
                    best = (c, s);
                }
            }
            (next[j], row[j]) = (best.0, best.1 as u32);
            if j > j_lo {
                stack.push((j_lo, j - 1, s_lo, best.1));
            }
            if j < j_hi {
                stack.push((j + 1, j_hi, best.1, s_hi));
            }
        }
        cost = next;
    }

    let mut means = vec![0.0; k];
    let mut runs = vec![0u8; n];
    let mut end = n - 1;
    for m in (0..k).rev() {
        let start = if m > 0 { starts[m][end] as usize } else { 0 };
        means[m] = mean(start, end);
        runs[start..=end].fill(m as u8);
        end = start.wrapping_sub(1);
    }
    (means, runs)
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
/// meets a few hundred centroids (9 s for 3M splats with SH degree 1 with
/// two levels only: one big coarse cluster took most of it on one thread).
/// A point near the border of two coarse clusters could only pick
/// centroids on its own side, so [`refine`] then lets each point search the
/// centroids of its [`NEAR`] nearest coarse clusters: SH RMS error 0.0172 →
/// 0.0165, against 0.0161 for splat-transform's full k-means (35 minutes on
/// its CPU path; this takes 4 s).
pub fn cluster(points: &[f32], dim: usize, k: usize) -> (Vec<f32>, Vec<u32>) {
    // All the same, e.g. scenes whose SH is all zero.
    let n = points.len() / dim;
    if n > 0 && points.chunks_exact(dim).all(|p| p == &points[..dim]) {
        return (points[..dim].to_vec(), vec![0; n]);
    }
    split(points, dim, k, true)
}

/// [`cluster`] runs plain k-means for at most this many centroids.
const LEAF: usize = 256;

/// Coarse clusters whose centroids each point searches in [`refine`].
const NEAR: usize = 4;

/// Lloyd iterations of [`refine`].
const REFINE_ITERATIONS: usize = 1;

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
    let occupied = members.iter().filter(|m| !m.is_empty()).count();
    if occupied < 2 {
        // (Nearly) all alike, e.g. scenes whose SH is all zero: splitting
        // again would see the same points and `k`, and plain k-means with
        // `k` centroids is what this avoids. A few centroids do.
        return kmeans(points, dim, LEAF);
    }
    // Each group gets one centroid plus its share of the rest, so the total
    // stays within `k`.
    let spare = k - occupied;
    struct Group {
        coarse: usize,
        members: Vec<u32>,
        k: usize,
        centroids: Vec<f32>,
        labels: Vec<u32>,
    }
    let mut groups: Vec<Group> = members
        .into_iter()
        .enumerate()
        .filter(|(_, members)| !members.is_empty())
        .map(|(coarse, members)| Group {
            coarse,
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
    // The centroids each coarse cluster's points were split into.
    let mut ranges = vec![0..0; coarse_k];
    for g in &groups {
        let offset = centroids.len() / dim;
        centroids.extend_from_slice(&g.centroids);
        ranges[g.coarse] = offset..centroids.len() / dim;
        for (&i, &label) in g.members.iter().zip(&g.labels) {
            labels[i as usize] = (offset + label as usize) as u32;
        }
    }
    if threaded {
        refine(points, dim, &coarse, &ranges, &mut centroids, &mut labels);
    }
    (centroids, labels)
}

/// Lloyd iterations where each point searches the centroids of its
/// [`NEAR`] nearest coarse clusters (`ranges[c]`: coarse cluster `c`'s
/// centroids) rather than only its own.
fn refine(
    points: &[f32],
    dim: usize,
    coarse: &[f32],
    ranges: &[std::ops::Range<usize>],
    centroids: &mut [f32],
    labels: &mut [u32],
) {
    for _ in 0..REFINE_ITERATIONS {
        let mut chunks: Vec<(usize, &mut [u32])> = labels
            .chunks_mut(CHUNK)
            .enumerate()
            .map(|(c, labels)| (c * CHUNK, labels))
            .collect();
        let centroids_now = &*centroids;
        let _ = parallel(&mut chunks, |(start, labels)| {
            for (j, label) in labels.iter_mut().enumerate() {
                let i = *start + j;
                let p = &points[i * dim..(i + 1) * dim];
                // The NEAR nearest coarse clusters, nearest first.
                let mut near = [(f32::INFINITY, usize::MAX); NEAR];
                for (c, centroid) in coarse.chunks_exact(dim).enumerate() {
                    let d = distance(p, centroid);
                    if d < near[NEAR - 1].0 {
                        let at = near.iter().position(|n| d < n.0).unwrap();
                        near.copy_within(at..NEAR - 1, at + 1);
                        near[at] = (d, c);
                    }
                }
                let mut best = (f32::INFINITY, *label as usize);
                for &(_, c) in near.iter().filter(|n| n.1 != usize::MAX) {
                    for k in ranges[c].clone() {
                        let d = distance(p, &centroids_now[k * dim..(k + 1) * dim]);
                        if d < best.0 {
                            best = (d, k);
                        }
                    }
                }
                *label = best.1 as u32;
            }
            Ok(())
        });
        update(points, dim, labels, centroids);
    }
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
    fn cluster_identical_points_quickly() {
        // E.g. a scene with all-zero SH: must not fall back to plain k-means
        // with all `k` centroids.
        let points = vec![0.0; 200_000 * 9];
        let t = std::time::Instant::now();
        let (centroids, labels) = cluster(&points, 9, 65536);
        assert!(t.elapsed().as_secs() < 10, "{:?}", t.elapsed());
        assert!(centroids.len() / 9 <= 65536);
        assert!(labels.iter().all(|&l| centroids[l as usize * 9] == 0.0));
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
