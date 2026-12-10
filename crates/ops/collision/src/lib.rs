//! Collision with the scene, for walking through it.
//!
//! Splats have no surface, so the scene is turned into a voxel grid: every
//! visible splat spreads its opacity over the cells its footprint covers
//! (`coverage`: how many times over, on average, an opaque surface fills a
//! cell's area), and cells covered enough count as solid. Small solid
//! clusters are floaters and get dropped. Mesh triangles mark the cells they
//! pass through. [`Walker`] then moves a capsule through the solid cells.
//!
//! The grid is axis-aligned in a frame whose +Y is the scene's up axis, so
//! "down" is a column of cells. Only solid cells are stored, as bit sets in
//! 8³ bricks, which keeps scenes with large empty volumes small.
//!
//! The grid is made of tiles: columns of [`TILE`]² cells, as high as the
//! scene, built one at a time from a [`CollisionSource`]. A walker only needs
//! the tiles around it, so [`CollisionGrid`] holds just those (tiles are
//! added with [`CollisionGrid::insert`] and dropped with
//! [`CollisionGrid::retain_tiles`]); [`CollisionGrid::build`] builds them all,
//! for small scenes and tests.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod source;
mod walker;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use glam::{IVec2, IVec3, Quat, Vec3};
use gw_core::Document;
use gw_core::cells::AROUND;
use rayon::prelude::*;

pub use self::source::{CollisionSource, TILE, Tile, tiles_around};
pub use self::walker::{Body, Walker};

/// Bricks are `BRICK³` cells.
const BRICK: i32 = 8;
const BRICK_CELLS: usize = (BRICK * BRICK * BRICK) as usize;
/// One bit per cell of a brick.
type Bits = [u64; BRICK_CELLS / 64];

/// Most samples per axis when spreading a large splat over cells.
const MAX_SAMPLES: usize = 24;
/// Splats fainter than this don't count.
const MIN_ALPHA: f32 = 0.02;

/// A tile's position, in tiles along X and Z of the grid frame.
pub type TileKey = IVec2;

/// How a scene is turned into solid cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionParams {
    /// Edge length of a cell, in world units.
    pub cell: f32,
    /// Coverage at which a cell counts as solid (1 = an opaque surface
    /// filling the cell's cross-section once).
    pub coverage: f32,
    /// Solid clusters of fewer cells are treated as floaters and dropped.
    pub min_cluster: usize,
    /// Splats wider than this many cells (1σ) are ignored: such huge ones are
    /// mostly sky and background haze, not something to stand on.
    pub max_splat_cells: f32,
}

impl CollisionParams {
    /// Defaults for cells of edge `cell`.
    pub fn with_cell(cell: f32) -> Self {
        Self {
            cell,
            coverage: 0.5,
            min_cluster: 64,
            max_splat_cells: 16.0,
        }
    }
}

/// The solid cells of the tiles built so far; see the module docs.
pub struct CollisionGrid {
    cell: f32,
    /// Rotation from world space into the grid's frame (+Y up).
    frame: Quat,
    /// The bricks of all tiles held.
    bricks: CellMap<Brick>,
    tiles: TileMap<TileStats>,
    /// Lowest solid cell's index along Y (`i32::MAX` if there is none).
    min_y: i32,
}

/// What [`CollisionGrid`] remembers about a tile besides its bricks.
#[derive(Clone, Copy)]
struct TileStats {
    min_y: i32,
    solid: usize,
}

impl CollisionGrid {
    /// An empty grid for the tiles of `source`.
    pub fn new(source: &CollisionSource) -> Self {
        Self {
            cell: source.params().cell,
            frame: source.frame(),
            bricks: CellMap::default(),
            tiles: TileMap::default(),
            min_y: i32::MAX,
        }
    }

    /// Builds every tile of the visible splats and meshes of `doc` at once.
    /// `frame` turns world space into a frame whose +Y points up (such as
    /// [`glam::Quat::IDENTITY`] for +Y up scenes).
    pub fn build(doc: &Document, frame: Quat, params: &CollisionParams) -> Self {
        let source = CollisionSource::new(doc, frame, params);
        let keys = source.tiles();
        let mut grid = Self::new(&source);
        let parts = parallel_chunks(keys.len(), 1, |range| {
            range
                .map(|i| source.build_tile(keys[i]))
                .collect::<Vec<_>>()
        });
        for tile in parts.into_iter().flatten() {
            grid.insert(tile);
        }
        grid
    }

    /// Adds (or replaces) a tile.
    pub fn insert(&mut self, tile: Tile) {
        let Tile { key, bricks } = tile;
        if self.has_tile(key) {
            self.retain_tiles(|k| k != key);
        }
        let mut stats = TileStats {
            min_y: i32::MAX,
            solid: 0,
        };
        for (brick_key, brick) in &bricks {
            stats.solid += brick
                .bits
                .iter()
                .map(|w| w.count_ones() as usize)
                .sum::<usize>();
            if let Some(y) = (0..BRICK).find(|&y| layer_has_bits(&brick.bits, y)) {
                stats.min_y = stats.min_y.min(brick_key.y * BRICK + y);
            }
        }
        self.min_y = self.min_y.min(stats.min_y);
        self.tiles.insert(key, stats);
        self.bricks.extend(bricks);
    }

    /// Whether tile `key` has been added.
    pub fn has_tile(&self, key: TileKey) -> bool {
        self.tiles.contains_key(&key)
    }

    /// Number of tiles held.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Drops the tiles for which `keep` is false.
    pub fn retain_tiles(&mut self, mut keep: impl FnMut(TileKey) -> bool) {
        let before = self.tiles.len();
        self.tiles.retain(|&key, _| keep(key));
        if self.tiles.len() == before {
            return;
        }
        let tiles = &self.tiles;
        self.bricks
            .retain(|&key, _| tiles.contains_key(&source::tile_of_brick(key)));
        self.min_y = self
            .tiles
            .values()
            .map(|t| t.min_y)
            .min()
            .unwrap_or(i32::MAX);
    }

    /// Edge length of a cell, in world units.
    pub fn cell(&self) -> f32 {
        self.cell
    }

    /// Rotation from world space into the grid's frame.
    pub fn frame(&self) -> Quat {
        self.frame
    }

    /// A world-space point in the grid's frame.
    pub fn to_grid(&self, world: Vec3) -> Vec3 {
        self.frame * world
    }

    /// A point in the grid's frame in world space.
    pub fn to_world(&self, p: Vec3) -> Vec3 {
        self.frame.inverse() * p
    }

    /// Number of solid cells in the tiles held.
    pub fn solid_cells(&self) -> usize {
        self.tiles.values().map(|t| t.solid).sum()
    }

    pub fn is_solid(&self, c: IVec3) -> bool {
        self.surface_in(c).is_some()
    }

    /// For a solid cell, the height of the surface in it: the mean height of
    /// what fills it. `None` if the cell is empty.
    fn surface_in(&self, c: IVec3) -> Option<f32> {
        let (key, index) = split(c);
        let brick = self.bricks.get(&key)?;
        (brick.bits[index / 64] & (1 << (index % 64)) != 0)
            .then(|| (c.y as f32 + brick.height[index] as f32 / 255.0) * self.cell)
    }

    /// The cell holding point `p` (in the grid frame).
    pub fn cell_of(&self, p: Vec3) -> IVec3 {
        (p / self.cell).floor().as_ivec3()
    }

    /// The highest surface (in a solid cell with an empty cell above it) at
    /// height `bottom < h ≤ top` under the square of half-width `radius`
    /// around `feet`. Taking the highest in a footprint bridges small holes.
    pub fn ground(&self, feet: Vec3, radius: f32, top: f32, bottom: f32) -> Option<f32> {
        let lo = self.cell_of(feet - Vec3::new(radius, 0.0, radius));
        let hi = self.cell_of(feet + Vec3::new(radius, 0.0, radius));
        let first = (top / self.cell).floor() as i32;
        // Nothing is solid below `min_y`, so columns needn't go further.
        let last = ((bottom / self.cell).floor() as i32).max(self.min_y);
        let mut best: Option<f32> = None;
        for x in lo.x..=hi.x {
            for z in lo.z..=hi.z {
                let Some(h) = self.column_top(x, z, first, last) else {
                    continue;
                };
                // A surface above `top` in this column is a wall.
                if h > bottom && h <= top {
                    best = Some(best.map_or(h, |b| b.max(h)));
                }
            }
        }
        best
    }

    /// The highest surface (in a solid cell with an empty cell above it) in
    /// column `x, z`, from cell `first` down to cell `last`.
    fn column_top(&self, x: i32, z: i32, first: i32, last: i32) -> Option<f32> {
        let mut above = self.is_solid(IVec3::new(x, first + 1, z));
        for y in (last..=first).rev() {
            let surface = self.surface_in(IVec3::new(x, y, z));
            if !above && surface.is_some() {
                return surface;
            }
            above = surface.is_some();
        }
        None
    }
}

/// Splits a cell index into its brick and its bit index in the brick.
fn split(c: IVec3) -> (IVec3, usize) {
    let key = IVec3::new(c.x >> 3, c.y >> 3, c.z >> 3);
    let l = c - key * BRICK;
    (key, (l.x + BRICK * (l.y + BRICK * l.z)) as usize)
}

/// Whether any cell in layer `y` of a brick is set.
fn layer_has_bits(bits: &Bits, y: i32) -> bool {
    (0..BRICK).any(|z| {
        let start = (BRICK * (y + BRICK * z)) as usize;
        // A row of 8 cells along X is one byte of one word.
        (bits[start / 64] >> (start % 64)) & 0xff != 0
    })
}

/// The solid cells of 8³, and where their surfaces are.
#[derive(Clone)]
struct Brick {
    bits: Bits,
    /// Per cell: the mean height of what fills it, in 255ths of the cell
    /// above its bottom. Without it, ground could only be read at cell tops,
    /// and a floor lying across a cell boundary would read a whole cell
    /// higher in some places than in others.
    height: [u8; BRICK_CELLS],
}

impl Brick {
    /// Makes `mesh`'s solid cells solid here too. Where both are, the mesh's
    /// height wins: it's exact.
    fn add_mesh(&mut self, mesh: &Brick) {
        for (word, (bits, mine)) in mesh.bits.iter().zip(&mut self.bits).enumerate() {
            *mine |= bits;
            for bit in (0..64).filter(|bit| bits & (1 << bit) != 0) {
                self.height[word * 64 + bit] = mesh.height[word * 64 + bit];
            }
        }
    }
}

/// Per cell, while a tile is built: the opacity spread into it, and its
/// sum weighted by height (in cells above the cell's bottom).
struct CoverageBrick {
    amount: [f32; BRICK_CELLS],
    height: [f32; BRICK_CELLS],
}

/// Coverage of the cells in a region of columns (cell indices `lo` up to
/// but not including `hi`, along X and Z); anything outside is ignored.
struct Coverage {
    inv_cell: f32,
    lo: IVec2,
    hi: IVec2,
    /// Index into `bricks` of each brick.
    index: CellMap<u32>,
    bricks: Vec<CoverageBrick>,
    /// The brick added to last, and its index: consecutive samples mostly
    /// land in the same brick, and this skips the hash lookup then.
    last: Option<(IVec3, usize)>,
}

impl Coverage {
    fn new(cell: f32, lo: IVec2, hi: IVec2) -> Self {
        Self {
            inv_cell: 1.0 / cell,
            lo,
            hi,
            index: CellMap::default(),
            bricks: Vec::new(),
            last: None,
        }
    }

    fn add(&mut self, p: Vec3, amount: f32) {
        let p = p * self.inv_cell;
        let c = p.floor();
        let ci = c.as_ivec3();
        if ci.x < self.lo.x || ci.x >= self.hi.x || ci.z < self.lo.y || ci.z >= self.hi.y {
            return;
        }
        let (key, cell) = split(ci);
        let brick = match self.last {
            Some((last, brick)) if last == key => brick,
            _ => {
                let next = self.bricks.len() as u32;
                let brick = *self.index.entry(key).or_insert(next) as usize;
                if brick == self.bricks.len() {
                    self.bricks.push(CoverageBrick {
                        amount: [0.0; BRICK_CELLS],
                        height: [0.0; BRICK_CELLS],
                    });
                }
                self.last = Some((key, brick));
                brick
            }
        };
        let brick = &mut self.bricks[brick];
        brick.amount[cell] += amount;
        brick.height[cell] += amount * (p.y - c.y);
    }

    /// The cells covered at least `threshold`.
    fn solid(self, threshold: f32) -> CellMap<Brick> {
        let bricks = self.bricks;
        self.index
            .into_iter()
            .filter_map(|(key, i)| {
                let cells = &bricks[i as usize];
                let mut brick = Brick {
                    bits: [0; BRICK_CELLS / 64],
                    height: [0; BRICK_CELLS],
                };
                for (i, &amount) in cells.amount.iter().enumerate() {
                    if amount >= threshold {
                        brick.bits[i / 64] |= 1 << (i % 64);
                        let mean = cells.height[i] / amount;
                        brick.height[i] = (mean * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
                brick.bits.iter().any(|&w| w != 0).then_some((key, brick))
            })
            .collect()
    }
}

/// Clears solid clusters (26-connected) of fewer than `min` cells, except
/// those reaching the edge of the region `(lo, hi)` (cell columns, as in
/// [`Coverage`]): they may go on outside it.
fn remove_small_clusters(bricks: &mut CellMap<Brick>, min: usize, (lo, hi): (IVec2, IVec2)) {
    if min <= 1 {
        return;
    }
    let is_set = |map: &CellMap<Brick>, c: IVec3| {
        let (key, index) = split(c);
        map.get(&key)
            .is_some_and(|b| b.bits[index / 64] & (1 << (index % 64)) != 0)
    };
    let is_visited = |map: &CellMap<Bits>, c: IVec3| {
        let (key, index) = split(c);
        map.get(&key)
            .is_some_and(|bits| bits[index / 64] & (1 << (index % 64)) != 0)
    };
    let on_edge = |c: IVec3| c.x == lo.x || c.x == hi.x - 1 || c.z == lo.y || c.z == hi.y - 1;
    let mut visited = CellMap::<Bits>::default();
    let mut small = Vec::new();
    let mut stack = Vec::new();
    let mut cluster = Vec::new();
    let keys: Vec<IVec3> = bricks.keys().copied().collect();
    for key in keys {
        for index in 0..BRICK_CELLS {
            if bricks[&key].bits[index / 64] & (1 << (index % 64)) == 0 {
                continue;
            }
            let i = index as i32;
            let start =
                key * BRICK + IVec3::new(i % BRICK, (i / BRICK) % BRICK, i / (BRICK * BRICK));
            if is_visited(&visited, start) {
                continue;
            }
            // Flood fill the cluster, remembering its cells while it's small.
            let mut size = 0;
            let mut reaches_edge = false;
            cluster.clear();
            stack.push(start);
            set_bit(&mut visited, start);
            while let Some(c) = stack.pop() {
                size += 1;
                reaches_edge |= on_edge(c);
                if size < min {
                    cluster.push(c);
                }
                for d in AROUND {
                    let n = c + d;
                    if is_set(bricks, n) && !is_visited(&visited, n) {
                        set_bit(&mut visited, n);
                        stack.push(n);
                    }
                }
            }
            if size < min && !reaches_edge {
                small.extend_from_slice(&cluster);
            }
        }
    }
    for c in small {
        let (key, index) = split(c);
        if let Some(brick) = bricks.get_mut(&key) {
            brick.bits[index / 64] &= !(1 << (index % 64));
        }
    }
}

fn set_bit(map: &mut CellMap<Bits>, c: IVec3) {
    let (key, index) = split(c);
    map.entry(key).or_insert([0; BRICK_CELLS / 64])[index / 64] |= 1 << (index % 64);
}

/// Runs `work` on `0..n` split into a chunk per thread (at most 8, and at
/// least `min` items each), side by side.
fn parallel_chunks<T: Send>(
    n: usize,
    min: usize,
    work: impl Fn(std::ops::Range<usize>) -> T + Sync,
) -> Vec<T> {
    let chunk = n
        .div_ceil(rayon::current_num_threads().min(8))
        .max(min)
        .max(1);
    let starts: Vec<usize> = (0..n).step_by(chunk).collect();
    starts
        .into_par_iter()
        .map(|start| work(start..(start + chunk).min(n)))
        .collect()
}

/// A hash map keyed by cell or brick indices, with a hash that is much
/// faster than the default (which resists deliberate collisions, not needed
/// here).
type CellMap<V> = HashMap<IVec3, V, BuildHasherDefault<CellHasher>>;
/// The same for tiles.
type TileMap<V> = HashMap<IVec2, V, BuildHasherDefault<CellHasher>>;

#[derive(Default)]
struct CellHasher(u64);

impl Hasher for CellHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u32(b as u32);
        }
    }

    fn write_i32(&mut self, i: i32) {
        self.write_u32(i as u32);
    }

    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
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
