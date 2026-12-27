//! Morton (Z-curve) order, and putting rows of data in an order in place.
//!
//! Splats in Morton order are near each other in memory when they're near
//! each other in space. The renderer reads every drawn splat's data in depth
//! order each frame, and splats at about the same depth are mostly near each
//! other too, so in this order they share cache lines and memory pages; in
//! a file's order (often the order a trainer made them in) nearly every
//! splat costs a memory read of its own, which can take most of the draw.
//! SOG files store their splats in this order too, so that neighbours in
//! their images are alike and compress better.

use glam::Vec3;
use rayon::prelude::*;

/// Bits per axis of a Morton key: 3 × 21 fill a `u64`. So many that far
/// outliers, which stretch the bounds, still leave the rest of the scene
/// millions of cells.
const BITS: u32 = 21;

/// The indices `0..len` in Morton order of `point(i)` within the bounds of
/// the finite points (other coordinates are clamped to them, NaN to their
/// low end). Ties keep their order.
pub(crate) fn order(len: usize, point: impl Fn(usize) -> Vec3 + Sync) -> Vec<u32> {
    let (lo, hi) = (0..len)
        .into_par_iter()
        .map(&point)
        .filter(|p| p.is_finite())
        .fold(
            || (Vec3::INFINITY, Vec3::NEG_INFINITY),
            |(lo, hi), p| (lo.min(p), hi.max(p)),
        )
        .reduce(
            || (Vec3::INFINITY, Vec3::NEG_INFINITY),
            |(a, b), (c, d)| (a.min(c), b.max(d)),
        );
    let cells = ((1u32 << BITS) - 1) as f32;
    let scale = cells / (hi - lo).max(Vec3::splat(f32::MIN_POSITIVE));
    // The index breaks ties, so the order is the same however the sort goes,
    // and points already in order stay where they are.
    let mut keyed: Vec<(u64, u32)> = (0..len)
        .into_par_iter()
        .map(|i| {
            // NaN saturates to cell 0.
            let c = ((point(i) - lo) * scale).clamp(Vec3::ZERO, Vec3::splat(cells));
            let key = spread(c.x as u32) | spread(c.y as u32) << 1 | spread(c.z as u32) << 2;
            (key, i as u32)
        })
        .collect();
    keyed.par_sort_unstable();
    keyed.into_par_iter().map(|(_, i)| i).collect()
}

/// The low 21 bits of `v` spread out to every third bit.
fn spread(v: u32) -> u64 {
    let mut x = u64::from(v) & 0x1f_ffff;
    x = (x | x << 32) & 0x001f_0000_0000_ffff;
    x = (x | x << 16) & 0x001f_0000_ff00_00ff;
    x = (x | x << 8) & 0x100f_00f0_0f00_f00f;
    x = (x | x << 4) & 0x10c3_0c30_c30c_30c3;
    (x | x << 2) & 0x1249_2492_4924_9249
}

/// Whether `order` leaves everything where it is.
pub(crate) fn is_identity(order: &[u32]) -> bool {
    order.iter().enumerate().all(|(t, &i)| t == i as usize)
}

/// Puts the items of `data` in `order`: item `t` becomes the old item
/// `order[t]`. In parallel, into a new array that then replaces it.
pub(crate) fn gather<T: Copy + Send + Sync>(data: &mut Vec<T>, order: &[u32]) {
    assert_eq!(data.len(), order.len(), "an item per index");
    *data = order.par_iter().map(|&i| data[i as usize]).collect();
}

/// Puts the rows of `blocks` (`row` items each, `size` rows a block) in
/// `order`: row `t` becomes the old row `order[t]`. In place, a cycle of the permutation at a time,
/// so a big array (higher-order SH: 45 floats a splat) isn't held twice;
/// it takes a bit per row to mark those placed, and two rows. On one
/// thread, a read from memory a row: [`gather`] is much faster where
/// holding the array twice is affordable.
pub(crate) fn permute_rows<T: Copy>(
    blocks: &mut [&mut [T]],
    size: usize,
    row: usize,
    order: &[u32],
) {
    if row == 0 {
        return;
    }
    let place = |i: usize| (i / size, i % size * row..(i % size + 1) * row);
    let mut placed = vec![0u64; order.len().div_ceil(64)];
    let mut held = Vec::with_capacity(row);
    // A row on its way: it may go to another block than it comes from, and
    // two can't be borrowed at once.
    let mut moved = Vec::with_capacity(row);
    for start in 0..order.len() {
        if placed[start / 64] & (1 << (start % 64)) != 0 {
            continue;
        }
        // Row `start` is overwritten first, so hold it; each row then takes
        // the one it comes from, until the cycle comes back to `start`.
        held.clear();
        let (block, at) = place(start);
        held.extend_from_slice(&blocks[block][at]);
        let mut t = start;
        loop {
            placed[t / 64] |= 1 << (t % 64);
            let from = order[t] as usize;
            let (to_block, to) = place(t);
            if from == start {
                blocks[to_block][to].copy_from_slice(&held);
                break;
            }
            let (block, at) = place(from);
            moved.clear();
            moved.extend_from_slice(&blocks[block][at]);
            blocks[to_block][to].copy_from_slice(&moved);
            t = from;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_spread_to_every_third() {
        assert_eq!(spread(0b111), 0b1001001);
        assert_eq!(spread(0x1f_ffff).count_ones(), 21);
        assert_eq!(spread(0x10_0000), 1 << 60);
    }

    #[test]
    fn neighbours_in_space_are_neighbours_in_order() {
        // An 8 × 8 × 8 grid in shuffled order: Morton order visits each
        // 2 × 2 × 2 block of it in eight consecutive places.
        let mut points: Vec<Vec3> = (0..512)
            .map(|i| Vec3::new((i % 8) as f32, (i / 8 % 8) as f32, (i / 64) as f32))
            .collect();
        let mut state = 12345u32;
        for i in (1..points.len()).rev() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            points.swap(i, (state >> 8) as usize % (i + 1));
        }
        let order = order(points.len(), |i| points[i]);
        for block in order.chunks(8) {
            let cell = |&i: &u32| (points[i as usize] / 2.0).floor();
            assert!(block.iter().all(|i| cell(i) == cell(&block[0])));
        }
    }

    #[test]
    fn ordered_points_stay_put() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::ONE, Vec3::ONE];
        assert!(is_identity(&order(points.len(), |i| points[i])));
        let nan = [Vec3::ONE, Vec3::NAN, Vec3::ZERO];
        assert_eq!(order(3, |i| nan[i]), [1, 2, 0]);
    }

    #[test]
    fn items_go_where_the_order_says() {
        let mut data = vec![10, 11, 12, 13];
        gather(&mut data, &[2, 0, 3, 1]);
        assert_eq!(data, [12, 10, 13, 11]);
    }

    #[test]
    fn rows_go_where_the_order_says() {
        let order = [3u32, 0, 4, 1, 2, 5];
        let mut data: Vec<u32> = (0..6).flat_map(|r| [r * 10, r * 10 + 1]).collect();
        // In blocks of four rows.
        let mut blocks: Vec<&mut [u32]> = data.chunks_mut(8).collect();
        permute_rows(&mut blocks, 4, 2, &order);
        let want: Vec<u32> = order.iter().flat_map(|&r| [r * 10, r * 10 + 1]).collect();
        assert_eq!(data, want);
    }
}
