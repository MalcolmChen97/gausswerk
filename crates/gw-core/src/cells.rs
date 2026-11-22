//! Cells of a regular 3D grid, as spatial hashes and flood fills walk them.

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
}
