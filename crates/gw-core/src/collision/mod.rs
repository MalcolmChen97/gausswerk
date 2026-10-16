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

mod walker;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use glam::{IVec3, Mat3, Mat4, Quat, Vec3};

use crate::{Document, SplatState};

pub use walker::{Body, Walker};

/// Bricks are `BRICK³` cells.
const BRICK: i32 = 8;
const BRICK_CELLS: usize = (BRICK * BRICK * BRICK) as usize;
/// One bit per cell of a brick.
type Bits = [u64; BRICK_CELLS / 64];

/// Most samples per axis when spreading a large splat over cells.
const MAX_SAMPLES: usize = 24;
/// Splats fainter than this don't count.
const MIN_ALPHA: f32 = 0.02;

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

/// The solid cells of a scene; see the module docs.
pub struct CollisionGrid {
    cell: f32,
    /// Rotation from world space into the grid's frame (+Y up).
    frame: Quat,
    bricks: CellMap<Brick>,
    /// Lowest solid cell's index along Y (`i32::MAX` if there is none).
    min_y: i32,
    solid: usize,
}

impl CollisionGrid {
    /// Builds the grid for the visible splats and meshes of `doc`. `frame`
    /// turns world space into a frame whose +Y points up (such as
    /// `UpAxis::to_y_up`). Spread over threads where there are any.
    pub fn build(doc: &Document, frame: Quat, params: &CollisionParams) -> Self {
        let to_grid = Mat4::from_quat(frame);
        // Hidden layers get `None`: their splats are skipped.
        let layers: Vec<Option<(Mat4, f32)>> = doc
            .layers
            .iter()
            .enumerate()
            .map(|(i, l)| {
                l.is_shown()
                    .then(|| (to_grid * doc.layer_matrix(i), l.adjust.opacity))
            })
            .collect();

        let n = doc.splats.len();
        let coverage = parallel_chunks(n, |range| {
            let mut coverage = Coverage::new(params.cell);
            splat_coverage(doc, range, &layers, params, &mut coverage);
            coverage
        })
        .into_iter()
        .reduce(|mut a, b| {
            a.merge(b);
            a
        })
        .unwrap_or_else(|| Coverage::new(params.cell));

        let mut bricks = coverage.solid(params.coverage);
        remove_small_clusters(&mut bricks, params.min_cluster);
        // Meshes are solid wherever they are, however small; where they
        // share a cell with splats, their height wins (it's exact).
        let mut meshes = Coverage::new(params.cell);
        mesh_coverage(doc, to_grid, params.cell, &mut meshes);
        for (key, mesh) in meshes.solid(0.5) {
            match bricks.get_mut(&key) {
                Some(brick) => {
                    for index in 0..BRICK_CELLS {
                        if mesh.bits[index / 64] & (1 << (index % 64)) != 0 {
                            brick.bits[index / 64] |= 1 << (index % 64);
                            brick.height[index] = mesh.height[index];
                        }
                    }
                }
                None => {
                    bricks.insert(key, mesh);
                }
            }
        }
        bricks.retain(|_, brick| brick.bits.iter().any(|&w| w != 0));

        let mut min_y = i32::MAX;
        let mut solid = 0;
        for (key, brick) in &bricks {
            solid += brick
                .bits
                .iter()
                .map(|w| w.count_ones() as usize)
                .sum::<usize>();
            if let Some(y) = (0..BRICK).find(|&y| layer_has_bits(&brick.bits, y)) {
                min_y = min_y.min(key.y * BRICK + y);
            }
        }
        Self {
            cell: params.cell,
            frame,
            bricks,
            min_y,
            solid,
        }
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

    /// Number of solid cells.
    pub fn solid_cells(&self) -> usize {
        self.solid
    }

    /// Height (in the grid frame) below which nothing is solid.
    pub fn bottom(&self) -> f32 {
        if self.min_y == i32::MAX {
            0.0
        } else {
            self.min_y as f32 * self.cell
        }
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
                let mut above = self.is_solid(IVec3::new(x, first + 1, z));
                for y in (last..=first).rev() {
                    let surface = self.surface_in(IVec3::new(x, y, z));
                    if let Some(h) = surface.filter(|_| !above) {
                        if h > bottom && h <= top {
                            best = Some(best.map_or(h, |b| b.max(h)));
                        }
                        // A surface above `top` in this column is a wall.
                        break;
                    }
                    above = surface.is_some();
                }
            }
        }
        best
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

/// Per cell, while the grid is built: the opacity spread into it, and its
/// sum weighted by height (in cells above the cell's bottom).
struct CoverageBrick {
    amount: [f32; BRICK_CELLS],
    height: [f32; BRICK_CELLS],
}

struct Coverage {
    inv_cell: f32,
    bricks: CellMap<Box<CoverageBrick>>,
}

impl Coverage {
    fn new(cell: f32) -> Self {
        Self {
            inv_cell: 1.0 / cell,
            bricks: CellMap::default(),
        }
    }

    fn add(&mut self, p: Vec3, amount: f32) {
        let p = p * self.inv_cell;
        let c = p.floor();
        let (key, index) = split(c.as_ivec3());
        let brick = self.bricks.entry(key).or_insert_with(|| {
            Box::new(CoverageBrick {
                amount: [0.0; BRICK_CELLS],
                height: [0.0; BRICK_CELLS],
            })
        });
        brick.amount[index] += amount;
        brick.height[index] += amount * (p.y - c.y);
    }

    fn merge(&mut self, other: Coverage) {
        for (key, cells) in other.bricks {
            match self.bricks.get_mut(&key) {
                Some(mine) => {
                    for i in 0..BRICK_CELLS {
                        mine.amount[i] += cells.amount[i];
                        mine.height[i] += cells.height[i];
                    }
                }
                None => {
                    self.bricks.insert(key, cells);
                }
            }
        }
    }

    /// The cells covered at least `threshold`.
    fn solid(self, threshold: f32) -> CellMap<Brick> {
        self.bricks
            .into_iter()
            .filter_map(|(key, cells)| {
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

/// Spreads splats `range` over the cells they cover. A splat is treated as
/// a disc along its two longest axes: an opaque Gaussian disc of 1σ radii
/// `a`, `b` hides an area of 2π·|a × b|.
fn splat_coverage(
    doc: &Document,
    range: std::ops::Range<usize>,
    layers: &[Option<(Mat4, f32)>],
    params: &CollisionParams,
    coverage: &mut Coverage,
) {
    let splats = &doc.splats;
    let cell = params.cell;
    let half = 0.5 * cell;
    let max_size = params.max_splat_cells * cell;
    let mut wu = [0.0f32; MAX_SAMPLES];
    let mut wv = [0.0f32; MAX_SAMPLES];
    for i in range {
        if doc.state[i].0 & (SplatState::HIDDEN | SplatState::DELETED) != 0 {
            continue;
        }
        let Some((model, layer_opacity)) = layers[doc.layer_of[i] as usize] else {
            continue;
        };
        let alpha = crate::primitive::sigmoid(splats.opacities[i]) * layer_opacity;
        if alpha < MIN_ALPHA {
            continue;
        }
        let [w, x, y, z] = splats.rotations[i];
        let q = Quat::from_xyzw(x, y, z, w);
        let q = if q.length_squared() > 0.0 {
            q.normalize()
        } else {
            Quat::IDENTITY
        };
        let linear = Mat3::from_mat4(model) * Mat3::from_quat(q);
        let s = Vec3::from(splats.scales[i]).exp();
        let mut axes = [
            linear.x_axis * s.x,
            linear.y_axis * s.y,
            linear.z_axis * s.z,
        ];
        axes.sort_by(|p, q| q.length_squared().total_cmp(&p.length_squared()));
        let [a, b, _] = axes;
        let (la, lb) = (a.length(), b.length());
        if la.is_nan() || la > max_size {
            continue;
        }
        let center = model.transform_point3(Vec3::from(splats.positions[i]));
        let total = alpha * std::f32::consts::TAU * a.cross(b).length() / (cell * cell);
        if 3.0 * la <= half {
            coverage.add(center, total);
            continue;
        }
        // Sample ±3σ on a grid at most half a cell apart; the weights of
        // the separable Gaussian are normalized so the samples add up to
        // `total`.
        let nu = ((6.0 * la / half).ceil() as usize).clamp(1, MAX_SAMPLES);
        let nv = ((6.0 * lb / half).ceil() as usize).clamp(1, MAX_SAMPLES);
        let fill = |w: &mut [f32], n: usize| {
            let mut sum = 0.0;
            for (k, w) in w[..n].iter_mut().enumerate() {
                let u = -3.0 + (k as f32 + 0.5) * 6.0 / n as f32;
                *w = (-0.5 * u * u).exp();
                sum += *w;
            }
            sum
        };
        let norm = total / (fill(&mut wu, nu) * fill(&mut wv, nv));
        for (ku, &wu) in wu[..nu].iter().enumerate() {
            let u = -3.0 + (ku as f32 + 0.5) * 6.0 / nu as f32;
            for (kv, &wv) in wv[..nv].iter().enumerate() {
                let v = -3.0 + (kv as f32 + 0.5) * 6.0 / nv as f32;
                let amount = wu * wv * norm;
                if amount > 1e-3 {
                    coverage.add(center + a * u + b * v, amount);
                }
            }
        }
    }
}

/// Cells crossed by the triangles of visible meshes.
fn mesh_coverage(doc: &Document, to_grid: Mat4, cell: f32, coverage: &mut Coverage) {
    for (layer_index, layer) in doc.layers.iter().enumerate() {
        let Some(scene) = layer.mesh_scene().filter(|_| layer.is_shown()) else {
            continue;
        };
        let layer_matrix = to_grid * doc.layer_matrix(layer_index);
        for (node, resolved) in scene.nodes.iter().zip(scene.resolve()) {
            let Some(mesh) = node.mesh.as_ref().filter(|_| resolved.visible) else {
                continue;
            };
            let m = layer_matrix * resolved.matrix;
            for prim in &mesh.primitives {
                let p = |i: u32| m.transform_point3(Vec3::from(prim.positions[i as usize]));
                for tri in prim.indices.as_chunks::<3>().0 {
                    let [a, b, c] = [p(tri[0]), p(tri[1]), p(tri[2])];
                    // Barycentric samples at most half a cell apart.
                    let longest = (b - a).length().max((c - a).length()).max((c - b).length());
                    let n = ((longest / (0.5 * cell)).ceil() as usize).clamp(1, 4096);
                    for i in 0..=n {
                        for j in 0..=n - i {
                            let (s, t) = (i as f32 / n as f32, j as f32 / n as f32);
                            coverage.add(a + (b - a) * s + (c - a) * t, 1.0);
                        }
                    }
                }
            }
        }
    }
}

/// Clears solid clusters (26-connected) of fewer than `min` cells.
fn remove_small_clusters(bricks: &mut CellMap<Brick>, min: usize) {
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
            cluster.clear();
            stack.push(start);
            set_bit(&mut visited, start);
            while let Some(c) = stack.pop() {
                size += 1;
                if size < min {
                    cluster.push(c);
                }
                for dz in -1..=1 {
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            let n = c + IVec3::new(dx, dy, dz);
                            if is_set(bricks, n) && !is_visited(&visited, n) {
                                set_bit(&mut visited, n);
                                stack.push(n);
                            }
                        }
                    }
                }
            }
            if size < min {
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

/// Runs `work` on `0..n` split into one chunk per thread (natively; on the
/// web, on this thread). Scoped threads may borrow from the caller's stack,
/// which is what lets them all read the document without copying it.
fn parallel_chunks<T: Send>(n: usize, work: impl Fn(std::ops::Range<usize>) -> T + Sync) -> Vec<T> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = std::thread::available_parallelism()
            .map_or(1, |t| t.get())
            .min(8);
        if threads > 1 && n > 100_000 {
            let chunk = n.div_ceil(threads);
            let work = &work;
            return std::thread::scope(|scope| {
                let handles: Vec<_> = (0..threads)
                    .map(|t| scope.spawn(move || work(t * chunk..((t + 1) * chunk).min(n))))
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
        }
    }
    vec![work(0..n)]
}

/// A hash map keyed by cell or brick indices, with a hash that is much
/// faster than the default (which resists deliberate collisions, not needed
/// here).
type CellMap<V> = HashMap<IVec3, V, BuildHasherDefault<CellHasher>>;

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
