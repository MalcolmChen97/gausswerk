//! Sample elimination (Yuksel 2015, "Sample Elimination for Generating
//! Poisson Disk Sample Sets"): thins dense samples on a surface down to a
//! count, spread about as evenly as possible. Every sample is weighed by how
//! closely its neighbours crowd it; the most crowded one goes, its
//! neighbours get lighter, and so on until the count is met.
//!
//! Samples only crowd neighbours that face about the same way, so the two
//! sides of a wall thinner than the spacing don't thin each other out.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use glam::{IVec3, Vec3};
use rayon::prelude::*;

use super::{Candidate, mix};

/// Yuksel's weight exponent α.
const ALPHA: i32 = 8;
/// Yuksel's β and γ: how close neighbours may come before they count as
/// no closer, so that clumps in the dense samples don't decide too much.
const BETA: f32 = 0.65;
const GAMMA: f32 = 1.5;
/// Neighbours whose normals are more than 60° apart don't crowd each other
/// (cos 60° in the candidates' normals, which are scaled by 127).
const FACING: i32 = 127 * 127 / 2;

/// The candidates to keep, `target` of them (all if there are fewer), as
/// indices in increasing order, for samples `spacing` apart.
pub(super) fn eliminate(points: &[Candidate], spacing: f32, target: usize) -> Vec<u32> {
    let n = points.len();
    if target >= n {
        return (0..n as u32).collect();
    }
    // The distance between neighbours if the samples were packed as
    // densely as they can be (hexagonally): only closer ones crowd.
    let d_max = spacing * (2.0 / 3f32.sqrt()).sqrt();
    let d_min = d_max * BETA * (1.0 - (target as f32 / n as f32).powf(GAMMA));
    let weight = |d2: f32| (1.0 - d2.sqrt().max(d_min) / d_max).powi(ALPHA);
    let grid = Grid::new(points, d_max);
    let mut weights: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| {
            let mut w = 0.0;
            grid.neighbours(points, i, |_, d2| w += weight(d2));
            w
        })
        .collect();
    let mut heap = Heap::new(&weights);
    let mut alive = vec![true; n];
    for _ in target..n {
        let i = heap.pop(&weights);
        alive[i] = false;
        grid.neighbours(points, i, |j, d2| {
            if alive[j] {
                weights[j] -= weight(d2);
                heap.lowered(j, &weights);
            }
        });
    }
    (0..n as u32).filter(|&i| alive[i as usize]).collect()
}

/// The candidates sorted into cubic cells, for finding neighbours.
struct Grid {
    size: f32,
    /// Candidate indices, by cell.
    order: Vec<u32>,
    /// Each cell's range in `order`.
    cells: HashMap<u64, (u32, u32), BuildHasherDefault<CellHasher>>,
}

impl Grid {
    fn new(points: &[Candidate], size: f32) -> Self {
        let mut keyed: Vec<(u64, u32)> = points
            .par_iter()
            .enumerate()
            .map(|(i, p)| (cell_key(cell_of(p.position, size)), i as u32))
            .collect();
        keyed.par_sort_unstable();
        let mut cells = HashMap::default();
        let mut start = 0;
        for run in keyed.chunk_by(|a, b| a.0 == b.0) {
            let end = start + run.len() as u32;
            cells.insert(run[0].0, (start, end));
            start = end;
        }
        Self {
            size,
            order: keyed.into_iter().map(|(_, i)| i).collect(),
            cells,
        }
    }

    /// Calls `f(j, d²)` for every candidate `j` other than `i` closer than
    /// the cell size to it (`d` apart) that faces about its way.
    fn neighbours(&self, points: &[Candidate], i: usize, mut f: impl FnMut(usize, f32)) {
        let p = &points[i];
        let c = cell_of(p.position, self.size);
        let r2 = self.size * self.size;
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let key = cell_key(c + IVec3::new(dx, dy, dz));
                    let Some(&(start, end)) = self.cells.get(&key) else {
                        continue;
                    };
                    for &j in &self.order[start as usize..end as usize] {
                        let j = j as usize;
                        let q = &points[j];
                        let d2 = q.position.distance_squared(p.position);
                        if j != i && d2 < r2 && facing(p.normal, q.normal) {
                            f(j, d2);
                        }
                    }
                }
            }
        }
    }
}

fn cell_of(p: Vec3, size: f32) -> IVec3 {
    (p / size).floor().as_ivec3()
}

/// 21 bits per axis. Cells farther apart than that share keys, which only
/// costs looking at more candidates: their distances still tell.
fn cell_key(c: IVec3) -> u64 {
    const MASK: u64 = (1 << 21) - 1;
    (c.x as u64 & MASK) | (c.y as u64 & MASK) << 21 | (c.z as u64 & MASK) << 42
}

fn facing(a: [i8; 3], b: [i8; 3]) -> bool {
    let dot: i32 = (0..3).map(|k| a[k] as i32 * b[k] as i32).sum();
    dot > FACING
}

/// Hashes cell keys with SplitMix64's finalizer: the standard library's
/// SipHash guards against crafted keys, which these aren't, at several
/// times the cost.
#[derive(Default)]
struct CellHasher(u64);

impl Hasher for CellHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = mix(self.0 ^ b as u64);
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = mix(self.0 ^ v);
    }
}

/// A max-heap of candidate indices by weight, in which a candidate's weight
/// can be lowered in place (`std`'s `BinaryHeap` can't find an item).
struct Heap {
    items: Vec<u32>,
    /// Each candidate's position in `items`.
    at: Vec<u32>,
}

impl Heap {
    fn new(weights: &[f32]) -> Self {
        let n = weights.len() as u32;
        let mut heap = Self {
            items: (0..n).collect(),
            at: (0..n).collect(),
        };
        for k in (0..weights.len() / 2).rev() {
            heap.sift_down(k, weights);
        }
        heap
    }

    /// Takes out the heaviest candidate (the heap mustn't be empty).
    fn pop(&mut self, weights: &[f32]) -> usize {
        let top = self.items.swap_remove(0);
        if let Some(&first) = self.items.first() {
            self.at[first as usize] = 0;
            self.sift_down(0, weights);
        }
        top as usize
    }

    /// Candidate `i`, still in the heap, got lighter.
    fn lowered(&mut self, i: usize, weights: &[f32]) {
        self.sift_down(self.at[i] as usize, weights);
    }

    fn sift_down(&mut self, mut k: usize, weights: &[f32]) {
        // Ties go to the lower index, so the result doesn't depend on
        // anything but the input.
        let above = |a: u32, b: u32| {
            let (wa, wb) = (weights[a as usize], weights[b as usize]);
            wa > wb || (wa == wb && a < b)
        };
        let len = self.items.len();
        loop {
            let mut top = k;
            for child in [2 * k + 1, 2 * k + 2] {
                if child < len && above(self.items[child], self.items[top]) {
                    top = child;
                }
            }
            if top == k {
                return;
            }
            self.items.swap(k, top);
            self.at[self.items[k] as usize] = k as u32;
            self.at[self.items[top] as usize] = top as u32;
            k = top;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_heap_pops_heaviest_first_after_lowering() {
        let mut weights = vec![3.0, 1.0, 4.0, 1.0, 5.0, 9.0, 2.0, 6.0];
        let mut heap = Heap::new(&weights);
        assert_eq!(heap.pop(&weights), 5);
        weights[4] = 0.5;
        heap.lowered(4, &weights);
        let order: Vec<usize> = (0..7).map(|_| heap.pop(&weights)).collect();
        // Equal weights (1.0) by index.
        assert_eq!(order, [7, 2, 0, 6, 1, 3, 4]);
    }
}
