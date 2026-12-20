//! Cells of a regular 3D grid, as spatial hashes and flood fills walk them.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use glam::IVec3;

/// The offsets from a cell to the 3 × 3 × 3 cells around it, itself
/// included (the middle one): x changes fastest, z slowest, as nested
/// loops over z, y, x would list them.
/// `for d in AROUND { visit(cell + d) }` stands in for three loops.
pub const AROUND: [IVec3; 27] = {
    let mut offsets = [IVec3::ZERO; 27];
    let mut i = 0;
    // (A `while`, as `for` can't run in a constant.)
    while i < 27 {
        let n = i as i32;
        offsets[i] = IVec3::new(n % 3 - 1, n / 3 % 3 - 1, n / 9 - 1);
        i += 1;
    }
    offsets
};

/// A hasher for small integer keys (cells, tiles, their packed indices):
/// the standard library's SipHash guards against keys chosen to collide,
/// which these aren't, at several times the cost. The mixing step is
/// rustc-hash's `FxHasher`'s (Copyright The Rust Project Developers,
/// MIT/Apache-2.0).
#[derive(Clone, Copy, Default)]
pub struct CellHasher(u64);

impl CellHasher {
    fn add(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl Hasher for CellHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.add(u64::from(b));
        }
    }

    fn write_i32(&mut self, i: i32) {
        self.add(u64::from(i as u32));
    }

    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    fn finish(&self) -> u64 {
        // The multiply leaves the best-mixed bits on top, but the table
        // indexes by the low ones: fold them down (MurmurHash3's finalizer).
        let mut h = self.0;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^ (h >> 33)
    }
}

/// A hash map keyed by cells (or tiles, or other small integers), with
/// [`CellHasher`].
pub type CellMap<K, V> = HashMap<K, V, BuildHasherDefault<CellHasher>>;

/// A hash set of cells, with [`CellHasher`].
pub type CellSet<K> = HashSet<K, BuildHasherDefault<CellHasher>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn around_lists_each_neighbour_once_in_loop_order() {
        let mut looped = Vec::new();
        for z in -1..=1 {
            for y in -1..=1 {
                for x in -1..=1 {
                    looped.push(IVec3::new(x, y, z));
                }
            }
        }
        assert_eq!(AROUND.to_vec(), looped);
        assert_eq!(AROUND[13], IVec3::ZERO);
    }

    #[test]
    fn hasher_spreads_neighbouring_cells() {
        use std::hash::BuildHasher;
        let hasher = BuildHasherDefault::<CellHasher>::default();
        let mut low_bits = HashSet::new();
        for x in 0..16 {
            for z in 0..16 {
                low_bits.insert(hasher.hash_one(IVec3::new(x, 0, z)) & 0xff);
            }
        }
        assert!(low_bits.len() > 140, "{} distinct", low_bits.len());
    }
}
