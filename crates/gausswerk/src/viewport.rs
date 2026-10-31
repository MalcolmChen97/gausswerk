//! The 3D viewport: camera input and the egui paint callback that draws the
//! meshes, background, plugin geometry and splats.

use crate::walk::{Walk, WalkInput, WalkSettings};
use eframe::egui;
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use gw_core::SelectionMode;
use gw_core::attributes::HistogramRequest;
use gw_render::{
    FrameParams, GpuSplats, GridFrame, GridRenderer, LayerParams, Lighting, MeshDraw, OrbitCamera,
    SceneFrame, SceneRenderer, SelectionRequest, SplatRenderer, SplitPart, wgpu,
};

/// GPU state stored in egui-wgpu's `callback_resources` type map, which is the
/// only place a paint callback can reach long-lived GPU objects.
pub struct ViewportResources {
    pub renderer: SplatRenderer,
    pub splats: Option<GpuSplats>,
    /// Meshes, environment lighting and the background.
    pub scene: SceneRenderer,
    pub grid: GridRenderer,
    /// To ask for more frames while contact shadows are worked out. Kept
    /// here rather than in the callback, which must be `Send`: a `Context`
    /// isn't in the threaded web build.
    pub ctx: egui::Context,
}

/// User-facing render options, set from the View menu (rendered with
/// [`FrameParams::mip_filter`], [`FrameParams::rings`] and so on). In the
/// plugin API, so View menu items can change them.
pub use gw_plugin_api::ViewSettings;

/// One frame's draw request. egui runs `prepare`/`paint` later, during rendering.
struct ViewportCallback {
    frame: FrameParams,
    scene: SceneFrame,
    grid: Option<GridFrame>,
    histograms: Option<HistogramRequest>,
    values: Option<gw_core::ShaderValues>,
}

impl CallbackTrait for ViewportCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = resources.get_mut::<ViewportResources>() {
            // Destructuring borrows each field on its own, so the scene can
            // be mutated while the splat renderer is read.
            let ViewportResources {
                renderer,
                splats,
                scene,
                grid,
                ctx,
            } = res;
            let busy = scene.update_contact_shadows(
                device,
                queue,
                encoder,
                &self.scene,
                splats.as_mut().map(|s| (&*renderer, s)),
                &self.frame,
            );
            if busy {
                ctx.request_repaint();
            }
            scene.update_sun_shadows(
                device,
                queue,
                encoder,
                &self.scene,
                splats.as_mut().map(|s| (&*renderer, s)),
                &self.frame,
            );
            let busy = scene.update_sky_light(
                device,
                queue,
                encoder,
                &self.scene,
                splats.as_mut().map(|s| (&*renderer, s)),
                &self.frame,
            );
            if busy {
                ctx.request_repaint();
            }
            scene.prepare(
                device,
                queue,
                encoder,
                &self.scene,
                renderer.occluder_layout(),
            );
            if let Some(frame) = &self.grid {
                grid.prepare(queue, frame);
            }
            if let Some(splats) = splats {
                renderer.prepare(device, queue, encoder, splats, &self.frame);
                if let Some(request) = &self.histograms {
                    renderer.histograms(queue, encoder, splats, request);
                }
                if let Some(shader) = &self.values {
                    // The app asks for one at a time, so it isn't refused.
                    renderer.values(device, queue, encoder, splats, shader);
                }
            }
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        if let Some(res) = resources.get::<ViewportResources>() {
            res.scene.paint(pass);
            // See-through meshes go between the splats (and grid) behind
            // them and those in front.
            if let Some(behind) = res.scene.behind_glass() {
                self.paint_splats(pass, res, Some(behind));
                res.scene.paint_glass(pass);
            }
            self.paint_splats(pass, res, res.scene.occluder());
            res.scene.paint_over(pass);
        }
    }
}

impl ViewportCallback {
    /// Paints the splats, and the grid between those beyond the ground and
    /// those in front of it (`FrameParams::split_plane`), hidden by
    /// `occluder` as the splat shader does.
    fn paint_splats(
        &self,
        pass: &mut wgpu::RenderPass<'static>,
        res: &ViewportResources,
        occluder: Option<&wgpu::BindGroup>,
    ) {
        if self.grid.is_some() {
            if let Some(splats) = &res.splats {
                res.renderer
                    .paint_part(pass, splats, occluder, SplitPart::Beyond);
            }
            res.grid
                .paint(pass, occluder.unwrap_or(res.renderer.no_occluder()));
            if let Some(splats) = &res.splats {
                res.renderer
                    .paint_part(pass, splats, occluder, SplitPart::Front);
            }
        } else if let Some(splats) = &res.splats {
            res.renderer.paint(pass, splats, occluder);
        }
    }
}

/// Reserves the rest of `ui` for the viewport.
pub fn allocate(ui: &mut egui::Ui) -> egui::Response {
    ui.allocate_response(ui.available_size(), egui::Sense::click_and_drag())
}

/// Mouse and movement preferences, saved between sessions.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NavigationSettings {
    /// Mouse-look speed (right drag), as a multiple of the default.
    pub look_speed: f32,
    /// Orbit speed (left drag), as a multiple of the default.
    pub orbit_speed: f32,
    /// How long mouse look lags behind the mouse, in seconds (0 = off). A
    /// little lag evens out uneven frames and mouse reports.
    pub look_smoothing: f32,
    /// Moving the mouse up looks down.
    pub invert_y: bool,
}

impl Default for NavigationSettings {
    fn default() -> Self {
        Self {
            look_speed: 1.0,
            orbit_speed: 1.0,
            look_smoothing: 0.03,
            invert_y: false,
        }
    }
}

impl NavigationSettings {
    pub const MIN_SPEED: f32 = 0.1;
    pub const MAX_SPEED: f32 = 10.0;
    pub const MAX_SMOOTHING: f32 = 0.2;
}

/// Radians turned per mouse count (raw motion) at look speed 1.
const LOOK_PER_COUNT: f32 = 0.003;
/// Mouse counts a right-button press can move before it's a look rather
/// than a click: the cursor is locked, so egui sees no movement itself.
const CLICK_COUNTS: f32 = 6.0;
/// How quickly flying and walking reach the speed asked for (and stop), per
/// second: about 0.1 s to full speed instead of jumping to it.
const MOVE_RESPONSE: f32 = 25.0;
/// How far the grid reaches from the orbit target, in orbit distances.
const GRID_REACH: f32 = 6.0;

/// Navigation state between frames.
#[derive(Default)]
pub struct Navigation {
    pub settings: NavigationSettings,
    /// Mouse look still to turn by (yaw, pitch in radians), eased in over
    /// [`NavigationSettings::look_smoothing`].
    pending_look: egui::Vec2,
    /// Flying velocity in camera space (as passed to [`OrbitCamera::fly`]),
    /// eased toward what the keys ask for.
    fly_velocity: glam::Vec3,
    /// The cursor is locked and hidden for mouse look.
    cursor_locked: bool,
    /// Mouse counts turned by since the right button went down.
    held_motion: f32,
    /// The camera moved while the right button was held: letting it go
    /// ends a flight rather than being a right click.
    flew: bool,
}

impl Navigation {
    /// Whether the last right-button press moved the camera (looked, flew
    /// or walked), so its release isn't a click to open the context menu.
    pub fn flew(&self) -> bool {
        self.flew
    }

    /// Locks the cursor in place and hides it while right-dragging, so mouse
    /// look turns as far as the mouse moves (raw motion keeps coming), and
    /// shows it again afterwards where it was.
    fn lock_cursor(&mut self, ctx: &egui::Context, lock: bool) {
        if lock == self.cursor_locked {
            return;
        }
        self.cursor_locked = lock;
        // eframe's web backend ignores (and logs) cursor commands.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            crate::pointer_lock::set_locked(lock);
        }
        #[cfg(not(target_arch = "wasm32"))]
        Self::grab_cursor(ctx, lock);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn grab_cursor(ctx: &egui::Context, lock: bool) {
        use egui::{ViewportCommand, viewport::CursorGrab};
        if lock {
            // Locked isn't available everywhere (X11): Confined then stays,
            // which at least keeps the cursor in the window.
            ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::Confined));
            ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::Locked));
            ctx.send_viewport_cmd(ViewportCommand::CursorVisible(false));
        } else {
            ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::None));
            ctx.send_viewport_cmd(ViewportCommand::CursorVisible(true));
        }
    }

    /// Turns the camera by part of the pending look, so it eases in.
    fn apply_look(&mut self, ctx: &egui::Context, camera: &mut OrbitCamera, dt: f32) {
        let smoothing = self.settings.look_smoothing;
        let share = if smoothing > 0.0 {
            1.0 - (-dt / smoothing).exp()
        } else {
            1.0
        };
        let mut turn = self.pending_look * share;
        // Finish once what's left is too small to see.
        if (self.pending_look - turn).length() < 1e-5 {
            turn = self.pending_look;
        } else {
            ctx.request_repaint();
        }
        self.pending_look -= turn;
        if turn != egui::Vec2::ZERO {
            camera.look(turn.x, turn.y);
        }
    }
}

/// Eases a velocity toward `target` over a frame of `dt` seconds, so moving
/// starts and stops smoothly.
pub fn approach(current: glam::Vec3, target: glam::Vec3, dt: f32) -> glam::Vec3 {
    let next = current.lerp(target, 1.0 - (-MOVE_RESPONSE * dt).exp());
    // Settle instead of creeping toward the target forever.
    if next.distance(target) < 1e-3 * current.length().max(target.length()) {
        target
    } else {
        next
    }
}

/// Camera controls. Right button held: fly (mouse look, WASD to move, Q/E down/up,
/// Shift faster, Ctrl slower, scroll changes speed), or with Tab walk (gravity
/// and collisions; Space jumps, Ctrl crouches, E takes off, scroll scales the player). Middle
/// drag pans and the wheel zooms. Left drag orbits and Shift + left drag pans,
/// unless a tool is active: then the left button belongs to the tool and Alt +
/// left drag orbits.
#[allow(clippy::too_many_arguments)]
pub fn navigate(
    ui: &egui::Ui,
    response: &egui::Response,
    camera: &mut OrbitCamera,
    tool_active: bool,
    nav: &mut Navigation,
    walk: &mut Walk,
    walk_settings: &mut WalkSettings,
    doc: Option<&gw_core::Document>,
) {
    let height = response.rect.height().max(1.0);
    let (secondary_down, motion, pointer_delta, modifiers, scroll, dt, focused, ppp) =
        ui.input(|i| {
            (
                i.pointer.secondary_down(),
                i.pointer.motion(),
                i.pointer.delta(),
                i.modifiers,
                i.smooth_scroll_delta.y,
                i.stable_dt.min(0.1),
                i.focused,
                i.pixels_per_point,
            )
        });

    // Losing focus (Alt+Tab) ends it too, so the cursor isn't left locked.
    let navigating = secondary_down && response.is_pointer_button_down_on() && focused;
    if !navigating {
        nav.fly_velocity = glam::Vec3::ZERO;
    }
    walk.navigating = navigating;
    if navigating && !nav.cursor_locked {
        // Just pressed.
        nav.held_motion = 0.0;
        nav.flew = false;
    }
    nav.lock_cursor(ui.ctx(), navigating);
    if navigating {
        // Raw mouse motion: unaccelerated, and it keeps coming while the
        // cursor is locked. Integrations without it (the web, tests) give
        // the cursor's movement, in pixels to roughly match.
        let counts = motion.unwrap_or(pointer_delta * ppp);
        nav.held_motion += counts.length();
        let keys_down = ui.input(|i| !i.keys_down.is_empty());
        nav.flew |= nav.held_motion > CLICK_COUNTS || keys_down || scroll != 0.0;
        let mut turn = counts * LOOK_PER_COUNT * nav.settings.look_speed;
        if nav.settings.invert_y {
            turn.y = -turn.y;
        }
        nav.pending_look += turn;
    }
    // What's left of a look eases out after the button is let go.
    nav.apply_look(ui.ctx(), camera, dt);

    if navigating {
        let key = |k| ui.input(|i| i.key_down(k)) as i32 as f32;
        use egui::Key;
        let pressed = |k| ui.input(|i| i.key_pressed(k));
        // Tab normally arrives through `walk::intercept_tab`; tests that
        // drive `ui` directly bypass it.
        if std::mem::take(&mut walk.tab_pressed) || pressed(Key::Tab) {
            walk.toggle();
        }
        if walk.enabled && pressed(Key::E) {
            walk.take_off();
        }
        if walk.enabled {
            let input = WalkInput {
                direction: glam::Vec3::new(
                    key(Key::D) - key(Key::A),
                    0.0,
                    key(Key::W) - key(Key::S),
                ),
                run: modifiers.shift,
                crouch: modifiers.command,
                jump: pressed(Key::Space),
                dt,
            };
            walk.update(ui.ctx(), camera, doc, walk_settings, &input);
            if scroll != 0.0 {
                walk_settings.scale((scroll * 0.002).exp());
                walk.rescaled = true;
            }
            ui.ctx().request_repaint();
            return;
        }
        let dir = glam::Vec3::new(
            key(Key::D) - key(Key::A),
            key(Key::E) - key(Key::Q),
            key(Key::W) - key(Key::S),
        );
        let boost = if modifiers.shift {
            4.0
        } else if modifiers.command {
            0.25
        } else {
            1.0
        };
        nav.fly_velocity = approach(nav.fly_velocity, dir.normalize_or_zero() * boost, dt);
        if nav.fly_velocity != glam::Vec3::ZERO {
            camera.fly(nav.fly_velocity, dt);
        }
        if scroll != 0.0 {
            camera.fly_speed = (camera.fly_speed * (scroll * 0.002).exp()).clamp(0.01, 100.0);
        }
        // Keep frames coming while keys are held, even without mouse movement.
        ui.ctx().request_repaint();
        return;
    }

    let delta = response.drag_delta();
    let primary = response.dragged_by(egui::PointerButton::Primary);
    let pan = response.dragged_by(egui::PointerButton::Middle)
        || (primary && !tool_active && modifiers.shift);
    let orbit = primary && !pan && (!tool_active || modifiers.alt);
    if pan {
        camera.pan(delta.x / height, delta.y / height);
    } else if orbit {
        let speed = std::f32::consts::PI / height * nav.settings.orbit_speed;
        camera.orbit(delta.x * speed, delta.y * speed);
    }
    if response.hovered() && scroll != 0.0 {
        camera.zoom((-scroll * 0.002).exp());
    }
}

/// Everything the renderers need for one frame besides the camera.
#[derive(Default)]
pub struct FrameExtras {
    pub selection: Option<SelectionRequest>,
    pub selection_preview: Option<SelectionMode>,
    /// See [`FrameParams::paint_preview`].
    pub paint_preview: Option<gw_core::paint::PaintPreview>,
    /// Don't highlight selected splats (see [`FrameParams::tint_selected`]).
    pub hide_selection: bool,
    pub layers: Vec<LayerParams>,
    pub selection_transform: Option<glam::Mat4>,
    pub selection_lattice: Option<gw_core::lattice::Lattice>,
    /// Pixel to find the depth at; see [`FrameParams::pick`].
    pub pick: Option<[f32; 2]>,
    /// See [`FrameParams::depth_range`].
    pub depth_range: Option<[f32; 2]>,
    pub mesh_draws: Vec<MeshDraw>,
    /// See [`SceneFrame::highlights`].
    pub face_highlights: Vec<gw_render::FaceHighlight>,
    pub lighting: Lighting,
    /// See [`FrameParams::exposure`].
    pub splat_exposure: f32,
    /// See [`FrameParams::relight`].
    pub relight: Option<gw_render::Relight>,
    /// Histograms of the splats' attributes to count this frame.
    pub histograms: Option<HistogramRequest>,
    /// A plugin's per-splat values to work out this frame.
    pub values: Option<gw_core::ShaderValues>,
    /// A plugin's colors for the splats (see [`FrameParams::colors`]).
    pub splat_colors: Option<gw_core::ShaderColors>,
    /// Plugins' lines, markers and meshes (see [`SceneFrame::geometry`]).
    pub geometry: gw_core::scene_geometry::SceneGeometry,
}

/// The paint callback that renders the meshes, background and splats into `rect`.
pub fn viewport_shape(
    ctx: &egui::Context,
    rect: egui::Rect,
    camera: &OrbitCamera,
    settings: &ViewSettings,
    extras: FrameExtras,
) -> egui::Shape {
    let ppp = ctx.pixels_per_point();
    let view = camera.view_matrix();
    let proj = camera.projection_matrix(rect.width() / rect.height().max(1.0));
    let viewport_px = [rect.width() * ppp, rect.height() * ppp];
    let scene = SceneFrame {
        view,
        proj,
        viewport_px,
        draws: extras.mesh_draws,
        lighting: extras.lighting,
        pick: extras.pick,
        highlights: extras.face_highlights,
        depth_range: extras.depth_range,
        geometry: extras.geometry,
    };
    let histograms = extras.histograms;
    let values = extras.values;
    let grid = settings.grid.then(|| GridFrame {
        view,
        proj,
        up: camera.up,
        mesh_occlusion: scene.is_active(),
        // A few times the view's distance: zooming out shows more of it.
        focus: Some((camera.target, camera.distance * GRID_REACH)),
    });
    let frame = FrameParams {
        view,
        proj,
        viewport_px,
        max_sh_degree: settings.max_sh_degree,
        mip_filter: settings.mip_filter,
        selection: extras.selection,
        selection_preview: extras.selection_preview,
        paint_preview: extras.paint_preview,
        tint_selected: !extras.hide_selection,
        only_selected: false,
        rings: settings.rings,
        tint_locked: settings.tint_locked,
        layers: extras.layers,
        selection_transform: extras.selection_transform,
        selection_lattice: extras.selection_lattice,
        pick: extras.pick,
        depth_range: extras.depth_range,
        mesh_occlusion: scene.is_active(),
        exposure: extras.splat_exposure,
        relight: extras.relight,
        split_plane: grid.as_ref().map(GridFrame::plane),
        colors: extras.splat_colors,
    };
    egui_wgpu::Callback::new_paint_callback(
        rect,
        ViewportCallback {
            frame,
            scene,
            grid,
            histograms,
            values,
        },
    )
    .into()
}
