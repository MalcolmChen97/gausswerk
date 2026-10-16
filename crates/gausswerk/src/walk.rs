//! Walk mode: right-drag navigation with gravity and collisions (Tab toggles
//! it with flying). The collision math lives in `gw_core::collision`; this
//! module keeps the grid up to date and moves the camera with the walker.

use eframe::egui;
use glam::Vec3;
use gw_core::Document;
use gw_core::collision::{Body, CollisionGrid, CollisionParams, Walker};
use gw_core::mesh::Id;
use gw_render::{OrbitCamera, UpAxis};

/// Walking options, saved between sessions (except the scene's scale).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WalkSettings {
    /// Scene units per meter. Scans have arbitrary units, so this scales the
    /// body, speeds and gravity to the scene. It belongs to the scene: it is
    /// guessed when walking starts in a newly opened one (see
    /// [`guess_units_per_meter`]), and the wheel changes it while walking.
    #[serde(skip)]
    pub units_per_meter: f32,
    /// Eye height above the feet, in meters.
    pub eye_height: f32,
}

impl Default for WalkSettings {
    fn default() -> Self {
        Self {
            units_per_meter: 1.0,
            eye_height: 1.65,
        }
    }
}

impl WalkSettings {
    pub const MIN_UNITS_PER_METER: f32 = 1e-3;
    pub const MAX_UNITS_PER_METER: f32 = 1e3;

    /// Eye height above the feet in scene units, standing or crouching.
    fn eye(&self, crouching: bool) -> f32 {
        let crouch = if crouching { CROUCH_HEIGHT } else { 1.0 };
        self.eye_height * crouch * self.units_per_meter
    }

    fn body(&self, crouching: bool) -> Body {
        let u = self.units_per_meter;
        Body {
            radius: 0.25 * u,
            // The top of the head, a little above the eyes.
            height: self.eye(crouching) + 0.12 * u,
            step: 0.35 * u,
        }
    }

    /// Collision cell size in scene units.
    fn cell(&self) -> f32 {
        0.1 * self.units_per_meter
    }

    /// Scales the player by `factor` (the wheel while walking).
    pub fn scale(&mut self, factor: f32) {
        self.units_per_meter = (self.units_per_meter * factor)
            .clamp(Self::MIN_UNITS_PER_METER, Self::MAX_UNITS_PER_METER);
    }
}

/// Walking speed in m/s; Shift runs, crouching (Ctrl) is slower.
const WALK_SPEED: f32 = 1.4;
const RUN_FACTOR: f32 = 2.5;
const CROUCH_FACTOR: f32 = 0.5;
/// Eye height while crouching, as a fraction of the standing one.
const CROUCH_HEIGHT: f32 = 0.6;
/// How quickly the eye follows crouching and standing up, per second.
const CROUCH_SMOOTHING: f32 = 12.0;
const JUMP_SPEED: f32 = 3.0;
const GRAVITY: f32 = 9.81;
/// The grid is rebuilt when the player is scaled by more than this.
const CELL_TOLERANCE: f32 = 1.3;
/// How quickly the eye catches up with a step up or down, per second.
const STEP_SMOOTHING: f32 = 15.0;

/// What a grid was built from, to tell when it's out of date.
#[derive(Clone, Copy, PartialEq)]
struct GridKey {
    document: Id,
    revision: u64,
    up: UpAxis,
}

/// Walk-mode state: whether right-drag walks or flies, and the walker.
#[derive(Default)]
pub struct Walk {
    /// Right-drag walks (instead of flying). Sticks across drags.
    pub enabled: bool,
    /// Right-dragging in the viewport (last frame): Tab then toggles walking
    /// instead of moving keyboard focus.
    pub navigating: bool,
    /// Tab was pressed while navigating (taken out of egui's input first).
    pub tab_pressed: bool,
    grid: Option<(GridKey, CollisionGrid)>,
    /// The grid is out of date and gets rebuilt next frame, once the
    /// "Building collision" note has been shown.
    rebuild: bool,
    walker: Option<Walker>,
    /// The eye position the walker last put the camera at: if the camera is
    /// elsewhere, something else moved it and the walker starts afresh.
    eye: Option<Vec3>,
    /// The feet's height in the grid frame as shown: eased over steps.
    feet_y: f32,
    /// The eye's height above the feet as shown: eased into crouches.
    eye_lift: f32,
    pub crouching: bool,
    /// Ctrl was let go, but there's no room to stand up.
    no_headroom: bool,
    /// The document `WalkSettings::units_per_meter` belongs to.
    scaled: Option<Id>,
}

/// Movement keys while walking, read by `viewport::navigate`.
pub struct WalkInput {
    /// x = right, z = forward (y unused).
    pub direction: Vec3,
    pub run: bool,
    pub crouch: bool,
    pub jump: bool,
    pub dt: f32,
}

impl Walk {
    /// Switches between walking and flying.
    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
        self.walker = None;
    }

    /// Stops walking (E takes off into flight).
    pub fn take_off(&mut self) {
        self.enabled = false;
        self.walker = None;
    }

    /// A note for the viewport: what walking is waiting for, if anything.
    pub fn note(&self) -> Option<&'static str> {
        if self.rebuild {
            Some("Building collision…")
        } else if self.walker.is_some_and(|w| w.no_ground) {
            Some("No ground below")
        } else if self.no_headroom {
            Some("No room to stand up")
        } else {
            None
        }
    }

    /// One frame of walking: moves `camera`'s eye with the walker.
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        camera: &mut OrbitCamera,
        doc: Option<&Document>,
        settings: &mut WalkSettings,
        input: &WalkInput,
    ) {
        let Some(doc) = doc else {
            return;
        };
        if self.scaled != Some(doc.id) {
            settings.units_per_meter = guess_units_per_meter(doc);
            self.scaled = Some(doc.id);
        }
        let key = GridKey {
            document: doc.id,
            revision: doc.revision,
            up: camera.up,
        };
        let current = self.grid.as_ref().is_some_and(|(k, grid)| {
            let ratio = settings.cell() / grid.cell();
            *k == key && ratio < CELL_TOLERANCE && ratio > 1.0 / CELL_TOLERANCE
        });
        if !current {
            if !self.rebuild {
                // Show the note first: building can take a moment.
                self.rebuild = true;
                ctx.request_repaint();
                return;
            }
            let params = CollisionParams::with_cell(settings.cell());
            let grid = CollisionGrid::build(doc, camera.up.to_y_up(), &params);
            self.grid = Some((key, grid));
            self.rebuild = false;
        }
        let Some((_, grid)) = &self.grid else {
            return;
        };

        let u = settings.units_per_meter;
        let eye = camera.eye();
        // Mouse look keeps the eye in place, up to rounding (relative to
        // the orbit distance, as the eye is computed from the target).
        let tolerance = 1e-3 * settings.eye(false).max(camera.distance);
        let moved = self.eye.is_none_or(|e| e.distance(eye) > tolerance);
        if moved || self.walker.is_none() {
            let eye = grid.to_grid(eye);
            let eye_height = settings.eye(self.crouching);
            let body = settings.body(self.crouching);
            self.feet_y = eye.y - eye_height;
            self.eye_lift = eye_height;
            self.walker = Some(Walker::new(grid, eye - Vec3::Y * eye_height, &body));
        }
        // `grid` borrows `self.grid` and `walker` borrows `self.walker`: the
        // borrow checker allows both because they are different fields.
        let Some(walker) = &mut self.walker else {
            return;
        };

        // Forward and right along the ground, from the camera's yaw (see
        // `OrbitCamera::eye`: the eye sits at +(sin, cos) from the target).
        let (sin, cos) = camera.yaw.sin_cos();
        let forward = Vec3::new(-sin, 0.0, -cos);
        let right = Vec3::new(cos, 0.0, -sin);
        // Crouch while Ctrl is held, and stand up once there's room.
        if input.crouch {
            self.crouching = true;
        } else if self.crouching && walker.fits(grid, &settings.body(false)) {
            self.crouching = false;
        }
        self.no_headroom = self.crouching && !input.crouch;
        let body = settings.body(self.crouching);
        let mut speed = WALK_SPEED * u;
        if self.crouching {
            speed *= CROUCH_FACTOR;
        } else if input.run {
            speed *= RUN_FACTOR;
        }
        let direction =
            (right * input.direction.x + forward * input.direction.z).normalize_or_zero();
        let jump = input.jump.then_some(JUMP_SPEED * u);
        walker.step(grid, &body, direction * speed, jump, GRAVITY * u, input.dt);

        // Ease the feet over steps (but follow falls and jumps exactly) and
        // the eye into crouches.
        let ease = |shown: &mut f32, target: f32, rate: f32| {
            *shown += (target - *shown) * (1.0 - (-rate * input.dt).exp());
            (target - *shown).abs() > 1e-3 * settings.eye(false)
        };
        let mut easing = ease(
            &mut self.eye_lift,
            settings.eye(self.crouching),
            CROUCH_SMOOTHING,
        );
        if walker.on_ground {
            easing |= ease(&mut self.feet_y, walker.feet.y, STEP_SMOOTHING);
        } else {
            self.feet_y = walker.feet.y;
        }
        if easing {
            ctx.request_repaint();
        }
        let eye_y = self.feet_y + self.eye_lift;
        let new_eye = grid.to_world(Vec3::new(walker.feet.x, eye_y, walker.feet.z));
        camera.target += new_eye - eye;
        self.eye = Some(camera.eye());
    }
}

/// Most scans are of a room, a house or a street: assume the bulk of a scene
/// reaches this many meters from its center.
const ASSUMED_SCENE_RADIUS: f32 = 8.0;

/// A first guess at a scene's units per meter, from its size (see
/// [`ASSUMED_SCENE_RADIUS`]). Mesh-only scenes are in meters (glTF's unit).
pub fn guess_units_per_meter(doc: &Document) -> f32 {
    // A sample of the visible splats is plenty for the scene's extent.
    let stride = (doc.splats.len() / 100_000).max(1);
    let points: Vec<[f32; 3]> = (0..doc.splats.len())
        .step_by(stride)
        .filter(|&i| !doc.state[i].is_deleted() && doc.layer(i).is_shown())
        .map(|i| {
            let model = doc.layer_matrix(doc.layer_of[i] as usize);
            model
                .transform_point3(doc.splats.positions[i].into())
                .into()
        })
        .collect();
    match gw_core::bounds::robust_bounds(&points) {
        Some((_, radius)) if radius > 0.0 => (radius / ASSUMED_SCENE_RADIUS).clamp(
            WalkSettings::MIN_UNITS_PER_METER,
            WalkSettings::MAX_UNITS_PER_METER,
        ),
        _ => 1.0,
    }
}

/// Takes Tab presses out of egui's input while right-dragging in the
/// viewport, so they toggle walking instead of moving keyboard focus (egui
/// handles focus before the app sees the input).
pub fn intercept_tab(walk: &mut Walk, raw: &mut egui::RawInput) {
    if !walk.navigating {
        return;
    }
    raw.events.retain(|event| match event {
        egui::Event::Key {
            key: egui::Key::Tab,
            pressed,
            repeat,
            ..
        } => {
            if *pressed && !*repeat {
                walk.tab_pressed = true;
            }
            false
        }
        _ => true,
    });
}
