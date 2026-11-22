//! A capsule that walks over the solid cells of a [`CollisionGrid`].

use glam::{IVec3, Vec2, Vec3};

use super::CollisionGrid;

/// The walker's body, in world units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    /// Radius of the capsule.
    pub radius: f32,
    /// From the feet to the top of the head.
    pub height: f32,
    /// Ledges up to this high are stepped onto; anything higher is a wall.
    pub step: f32,
}

impl Body {
    /// The capsule's segment (heights above the feet of its two ends). Its
    /// bottom sphere starts at step height, so ledges below that are left to
    /// the ground check (which steps onto them) instead of blocking.
    fn segment(&self) -> (f32, f32) {
        let low = self.step + self.radius;
        (low, (self.height - self.radius).max(low))
    }

    /// Half-width of the footprint searched for ground: smaller than the
    /// capsule, so the walker doesn't stand on an edge it barely touches.
    fn foot(&self) -> f32 {
        0.5 * self.radius
    }
}

/// Where the walker is and how it falls. All positions are in the grid's
/// frame (+Y up; see [`CollisionGrid::to_grid`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Walker {
    /// The point between the feet.
    pub feet: Vec3,
    /// Speed along +Y (negative while falling).
    pub vertical_speed: f32,
    pub on_ground: bool,
    /// There is nothing to land on below: the walker hovers instead of
    /// falling forever.
    pub no_ground: bool,
}

/// Collision passes per substep: each pushes out of the deepest contact.
const PASSES: usize = 4;
/// Most substeps per [`Walker::step`] (moves are split to at most half a cell
/// each, so fast falls don't tunnel through floors).
const MAX_SUBSTEPS: usize = 64;
/// Ground this far below the feet (in cells) still counts as under them:
/// surface heights are stored to 1/255 of a cell.
const GROUND_TOLERANCE: f32 = 0.01;

impl Walker {
    /// A walker with its feet at `feet`, raised onto the ground if that is
    /// above the feet but below the head (such as when the camera flew
    /// closer to the floor than the eye height).
    pub fn new(grid: &CollisionGrid, feet: Vec3, body: &Body) -> Self {
        let mut walker = Self {
            feet,
            vertical_speed: 0.0,
            on_ground: false,
            no_ground: false,
        };
        let top = feet.y + body.height;
        if let Some(g) = grid.ground(
            feet,
            body.foot(),
            top,
            feet.y - GROUND_TOLERANCE * grid.cell(),
        ) {
            walker.feet.y = g;
            walker.on_ground = true;
        }
        walker.resolve(grid, body);
        walker
    }

    /// Moves for `dt` seconds at `velocity` (horizontal; Y is ignored),
    /// under `gravity` (world units per s², pulling along −Y). `jump`, if
    /// given, is the upward speed to jump with when on the ground.
    pub fn step(
        &mut self,
        grid: &CollisionGrid,
        body: &Body,
        velocity: Vec3,
        jump: Option<f32>,
        gravity: f32,
        dt: f32,
    ) {
        if let Some(speed) = jump
            && self.on_ground
        {
            self.vertical_speed = speed;
            self.on_ground = false;
        }
        // With nothing at all to land on below, stay at this height (such as
        // after walking off the edge of the scene).
        self.no_ground = !self.on_ground
            && self.vertical_speed <= 0.0
            && grid
                .ground(
                    self.feet,
                    body.foot(),
                    self.feet.y + body.step,
                    f32::NEG_INFINITY,
                )
                .is_none();
        if self.no_ground {
            self.vertical_speed = 0.0;
        } else if !self.on_ground {
            // Falls top out at about 30 m/s for Earth's gravity.
            self.vertical_speed = (self.vertical_speed - gravity * dt).max(-3.0 * gravity);
        }
        let motion = Vec3::new(velocity.x, self.vertical_speed, velocity.z) * dt;
        let substeps =
            ((motion.length() / (0.5 * grid.cell())).ceil() as usize).clamp(1, MAX_SUBSTEPS);
        let delta = motion / substeps as f32;
        for _ in 0..substeps {
            self.feet += delta;
            self.land(grid, body);
            self.resolve(grid, body);
        }
    }

    /// Stands on the ground under the feet: ground up to step height above
    /// them is stepped onto, and while walking (not falling) ground up to step
    /// height below is followed down (stairs, slopes).
    fn land(&mut self, grid: &CollisionGrid, body: &Body) {
        if self.vertical_speed > 0.0 {
            self.on_ground = false;
            return;
        }
        let down = if self.on_ground { body.step } else { 0.0 };
        // Just below the feet still counts (surface heights are rounded).
        let bottom = self.feet.y - down - GROUND_TOLERANCE * grid.cell();
        match grid.ground(self.feet, body.foot(), self.feet.y + body.step, bottom) {
            Some(g) => {
                self.feet.y = g;
                self.on_ground = true;
                self.vertical_speed = 0.0;
            }
            None => self.on_ground = false,
        }
    }

    /// Pushes the capsule out of solid cells: sideways out of walls, down
    /// from ceilings (which also stops a jump).
    fn resolve(&mut self, grid: &CollisionGrid, body: &Body) {
        for _ in 0..PASSES {
            let Some((depth, dir)) = self.deepest_contact(grid, body) else {
                return;
            };
            self.feet += dir * (depth + 1e-4 * grid.cell());
            if dir.y < 0.0 {
                self.vertical_speed = self.vertical_speed.min(0.0);
            }
        }
    }

    /// Whether `body` fits where the walker stands (such as standing up
    /// again after crouching under something low).
    pub fn fits(&self, grid: &CollisionGrid, body: &Body) -> bool {
        self.deepest_contact(grid, body)
            .is_none_or(|(depth, _)| depth <= 1e-3 * grid.cell())
    }

    /// The capsule's deepest overlap with a solid cell (floors excepted):
    /// how far to move to get out of it, and along what.
    fn deepest_contact(&self, grid: &CollisionGrid, body: &Body) -> Option<(f32, Vec3)> {
        let r = body.radius;
        let cell = grid.cell();
        let (low, high) = body.segment();
        let (y0, y1) = (self.feet.y + low, self.feet.y + high);
        let lo = grid.cell_of(Vec3::new(self.feet.x - r, y0 - r, self.feet.z - r));
        let hi = grid.cell_of(Vec3::new(self.feet.x + r, y1 + r, self.feet.z + r));
        let feet = Vec2::new(self.feet.x, self.feet.z);
        // The deepest contact: how far to move, and along what.
        let mut deepest: Option<(f32, Vec3)> = None;
        for x in lo.x..=hi.x {
            for z in lo.z..=hi.z {
                let min_xz = Vec2::new(x as f32, z as f32) * cell;
                let max_xz = min_xz + cell;
                let to_feet = feet - feet.clamp(min_xz, max_xz);
                let horizontal = to_feet.length();
                if horizontal >= r {
                    continue;
                }
                for y in lo.y..=hi.y {
                    if !grid.is_solid(IVec3::new(x, y, z)) {
                        continue;
                    }
                    let (min_y, max_y) = (y as f32 * cell, (y + 1) as f32 * cell);
                    let above = min_y >= y1;
                    let vertical = (min_y - y1).max(y0 - max_y).max(0.0);
                    if horizontal * horizontal + vertical * vertical >= r * r {
                        continue;
                    }
                    let footprint = (min_xz, max_xz);
                    let Some(push) = push_out(r, feet, footprint, to_feet, vertical, above) else {
                        continue; // Floor: the ground check's business.
                    };
                    if deepest.is_none_or(|(d, _)| push.0 > d) {
                        deepest = Some(push);
                    }
                }
            }
        }
        deepest
    }
}

/// How far, and along what, to move a capsule of radius `r` with its axis
/// at `feet` (`to_feet` from the nearest point of a solid cell's footprint
/// `min_xz..max_xz`, and `vertical` from its heights) out of the cell.
/// `None` for a cell under the capsule's axis: a floor.
fn push_out(
    r: f32,
    feet: Vec2,
    (min_xz, max_xz): (Vec2, Vec2),
    to_feet: Vec2,
    vertical: f32,
    above: bool,
) -> Option<(f32, Vec3)> {
    let horizontal = to_feet.length();
    if vertical > horizontal {
        if !above {
            return None;
        }
        let depth = (r * r - horizontal * horizontal).sqrt() - vertical;
        Some((depth, Vec3::NEG_Y))
    } else {
        let clearance = (r * r - vertical * vertical).sqrt();
        if horizontal > 1e-6 {
            let dir = to_feet / horizontal;
            Some((clearance - horizontal, Vec3::new(dir.x, 0.0, dir.y)))
        } else {
            // Inside the cell's column: out through the nearest side.
            let exits = [
                (max_xz.x - feet.x, Vec3::X),
                (feet.x - min_xz.x, Vec3::NEG_X),
                (max_xz.y - feet.y, Vec3::Z),
                (feet.y - min_xz.y, Vec3::NEG_Z),
            ];
            let (exit, dir) = exits
                .into_iter()
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap();
            Some((exit + clearance, dir))
        }
    }
}
