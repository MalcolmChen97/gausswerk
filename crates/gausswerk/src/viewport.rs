//! The 3D viewport: camera input and the egui paint callback that draws the
//! meshes, background, plugin geometry and splats.

use crate::walk::{Walk, WalkInput, WalkSettings};
use eframe::egui;
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use gw_core::SelectionMode;
use gw_core::attributes::HistogramRequest;
use gw_render::{
    FrameParams, GpuSplats, GridFrame, GridRenderer, LayerParams, Lighting, MeshDraw, OrbitCamera,
    SceneFrame, SceneRenderer, SelectionRequest, SplatRenderer, SplitPart, ViewportTarget, wgpu,
};

/// GPU state stored in egui-wgpu's `callback_resources` type map, which is the
/// only place a paint callback can reach long-lived GPU objects.
pub struct ViewportResources {
    pub renderer: SplatRenderer,
    pub splats: Option<GpuSplats>,
    /// Meshes, environment lighting and the background.
    pub scene: SceneRenderer,
    pub grid: GridRenderer,
    /// What the renderers above draw into, drawn onto the window.
    pub target: ViewportTarget,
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
                ..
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
            // Everything is drawn here, into the float target; `paint` only
            // draws that onto the window.
            let size = self.frame.viewport_px.map(|v| v.round() as u32);
            let mut pass = res.target.begin(device, encoder, size);
            self.draw(&mut pass, res);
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
            res.target.paint(pass);
        }
    }
}

impl ViewportCallback {
    /// Draws the meshes, splats, grid and plugin geometry into `pass`.
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, res: &ViewportResources) {
        res.scene.paint(pass);
        // See-through meshes go between the splats (and grid) behind them
        // and those in front.
        if let Some(behind) = res.scene.behind_glass() {
            self.paint_splats(pass, res, Some(behind));
            res.scene.paint_glass(pass);
        }
        self.paint_splats(pass, res, res.scene.occluder());
        res.scene.paint_over(pass);
    }

    /// Paints the splats, and the grid between those beyond the ground and
    /// those in front of it (`FrameParams::split_plane`), hidden by
    /// `occluder` as the splat shader does.
    fn paint_splats(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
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
///
/// `extend_up` points above the space left are the viewport's too (a gap
/// below the options bar that shows the scene).
pub fn allocate(ui: &mut egui::Ui, extend_up: f32) -> egui::Response {
    let mut rect = ui.available_rect_before_wrap();
    rect.min.y -= extend_up;
    ui.allocate_rect(rect, egui::Sense::click_and_drag())
}

/// What a drag in the viewport does to the camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CameraDrag {
    Orbit,
    Pan,
    Zoom,
}

/// What dragging with these buttons held does to the camera, if anything.
/// The middle button orbits whatever tool is active, Shift pans and Ctrl
/// zooms. Alt + left acts as the middle button (Blender's "emulate 3 button
/// mouse"), as does the plain left button in a build without any tool.
fn camera_drag(
    left: bool,
    middle: bool,
    modifiers: egui::Modifiers,
    tool_active: bool,
) -> Option<CameraDrag> {
    (middle || (left && (modifiers.alt || !tool_active))).then_some(if modifiers.shift {
        CameraDrag::Pan
    } else if modifiers.command {
        CameraDrag::Zoom
    } else {
        CameraDrag::Orbit
    })
}

/// How much a drag over the viewport's whole height zooms, as a power of e.
const ZOOM_PER_HEIGHT: f32 = 3.0;

/// Mouse and movement preferences, saved between sessions.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NavigationSettings {
    /// Mouse-look speed (right drag), as a multiple of the default.
    pub look_speed: f32,
    /// Orbit speed (middle drag), as a multiple of the default.
    pub orbit_speed: f32,
    /// How long mouse look lags behind the mouse, in seconds (0 = off). A
    /// little lag evens out uneven frames and mouse reports.
    pub look_smoothing: f32,
    /// Moving the mouse up turns the view the other way: looking and orbiting.
    pub invert_y: bool,
    /// Zoom towards the point under the cursor rather than the orbit target.
    pub zoom_to_cursor: bool,
}

impl Default for NavigationSettings {
    fn default() -> Self {
        Self {
            look_speed: 1.0,
            orbit_speed: 1.0,
            look_smoothing: 0.03,
            invert_y: false,
            zoom_to_cursor: false,
        }
    }
}

impl NavigationSettings {
    pub const MIN_SPEED: f32 = 0.1;
    pub const MAX_SPEED: f32 = 10.0;
    pub const MAX_SMOOTHING: f32 = 0.2;

    /// The yaw and pitch a drag of `delta` orbits by, in a view `height`
    /// points tall.
    pub fn orbit_angles(&self, delta: egui::Vec2, height: f32) -> (f32, f32) {
        let speed = std::f32::consts::PI / height * self.orbit_speed;
        let dy = if self.invert_y { -delta.y } else { delta.y };
        (delta.x * speed, dy * speed)
    }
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
/// and collisions; Space jumps, Ctrl crouches, E takes off, scroll scales the player).
/// The wheel zooms, and middle drag orbits, pans or zooms (see [`camera_drag`]).
#[expect(
    clippy::too_many_arguments,
    reason = "the camera, navigation and walk state are separate fields of the app, each borrowed mutably"
)]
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
    let left = response.dragged_by(egui::PointerButton::Primary);
    let middle = response.dragged_by(egui::PointerButton::Middle);
    match camera_drag(left, middle, modifiers, tool_active) {
        Some(CameraDrag::Pan) => camera.pan(delta.x / height, delta.y / height),
        Some(CameraDrag::Orbit) => {
            let (yaw, pitch) = nav.settings.orbit_angles(delta, height);
            camera.orbit(yaw, pitch);
        }
        // Dragging up (a negative `delta.y`) moves in, towards where the
        // drag started.
        Some(CameraDrag::Zoom) => {
            let factor = (delta.y / height * ZOOM_PER_HEIGHT).exp();
            let origin = ui.input(|i| i.pointer.press_origin());
            zoom(
                camera,
                factor,
                nav.settings.zoom_to_cursor,
                response.rect,
                origin,
            );
        }
        None => {}
    }
    if response.hovered() && scroll != 0.0 {
        let factor = (-scroll * 0.002).exp();
        let cursor = response.hover_pos();
        zoom(
            camera,
            factor,
            nav.settings.zoom_to_cursor,
            response.rect,
            cursor,
        );
    }
}

/// Zooms by `factor`, towards the point under `cursor` (in the viewport
/// `rect`) if `to_cursor`, else towards the orbit target.
fn zoom(
    camera: &mut OrbitCamera,
    factor: f32,
    to_cursor: bool,
    rect: egui::Rect,
    cursor: Option<egui::Pos2>,
) {
    match cursor.filter(|_| to_cursor && rect.height() > 0.0) {
        Some(cursor) => {
            let at = (cursor - rect.min) / rect.size();
            let ndc = glam::Vec2::new(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0);
            let point = camera.point_at_target_depth(ndc, rect.aspect_ratio());
            camera.zoom_about(factor, point);
        }
        None => camera.zoom(factor),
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
    /// See [`FrameParams::selection_soft`].
    pub selection_soft: Option<std::sync::Arc<gw_core::soft::SoftField>>,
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

/// The paint callback that renders the meshes, background and splats of the
/// viewport `rect` into `render_rect`, which holds it: the same view drawn
/// past the viewport's edges (under the Floating theme's see-through
/// panels), what's in `rect` landing on the same pixels as it would drawn
/// into `rect` alone. The camera, tools and picking stay in `rect`'s terms.
pub fn viewport_shape(
    ctx: &egui::Context,
    rect: egui::Rect,
    render_rect: egui::Rect,
    camera: &OrbitCamera,
    settings: &ViewSettings,
    extras: FrameExtras,
) -> egui::Shape {
    let ppp = ctx.pixels_per_point();
    let view = camera.view_matrix();
    let proj = camera.projection_matrix(rect.width() / rect.height().max(1.0));
    let render_rect = if render_rect.contains_rect(rect) {
        render_rect
    } else {
        rect
    };
    let proj = widen_projection(proj, rect, render_rect);
    let viewport_px = [render_rect.width() * ppp, render_rect.height() * ppp];
    // Pixel positions the GPU is given are the viewport's (`rect`'s): move
    // them to where `rect` is in what's drawn.
    let offset = (rect.min - render_rect.min) * ppp;
    let offset = [offset.x, offset.y];
    let pick = extras.pick.map(|p| offset_px(p, offset));
    let selection = extras.selection.map(|request| SelectionRequest {
        shape: offset_shape(request.shape, offset),
        ..request
    });
    let scene = SceneFrame {
        view,
        proj,
        viewport_px,
        draws: extras.mesh_draws,
        lighting: extras.lighting,
        pick,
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
        selection,
        selection_preview: extras.selection_preview,
        paint_preview: extras.paint_preview,
        tint_selected: !extras.hide_selection,
        only_selected: false,
        rings: settings.rings,
        tint_locked: settings.tint_locked,
        layers: extras.layers,
        selection_transform: extras.selection_transform,
        selection_lattice: extras.selection_lattice,
        selection_soft: extras.selection_soft,
        pick,
        depth_range: extras.depth_range,
        mesh_occlusion: scene.is_active(),
        exposure: extras.splat_exposure,
        relight: extras.relight,
        split_plane: grid.as_ref().map(GridFrame::plane),
        colors: extras.splat_colors,
    };
    egui_wgpu::Callback::new_paint_callback(
        render_rect,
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

/// `proj`, the camera's projection for the viewport `rect`, widened to
/// draw all of `render_rect` (which holds `rect`): an off-center frustum
/// with the same focal length, so what's in `rect` lands on the same pixels
/// as with `proj` drawn into `rect` alone. `proj` itself if they're the same.
fn widen_projection(proj: glam::Mat4, rect: egui::Rect, render_rect: egui::Rect) -> glam::Mat4 {
    if render_rect == rect {
        return proj;
    }
    let center = rect.center();
    let half = (rect.size() * 0.5).max(egui::vec2(0.5, 0.5));
    // `render_rect`'s edges in `rect`'s normalized device coordinates (y up).
    let (left, right) = (
        (render_rect.left() - center.x) / half.x,
        (render_rect.right() - center.x) / half.x,
    );
    let (bottom, top) = (
        (center.y - render_rect.bottom()) / half.y,
        (center.y - render_rect.top()) / half.y,
    );
    // Maps [left, right] × [bottom, top] onto [-1, 1]², in clip space
    // (so times w): x' = (2x − (right + left)·w) / (right − left).
    let squeeze = glam::Mat4::from_cols(
        glam::Vec4::new(2.0 / (right - left), 0.0, 0.0, 0.0),
        glam::Vec4::new(0.0, 2.0 / (top - bottom), 0.0, 0.0),
        glam::Vec4::Z,
        glam::Vec4::new(
            -(right + left) / (right - left),
            -(top + bottom) / (top - bottom),
            0.0,
            1.0,
        ),
    );
    squeeze * proj
}

fn offset_px(p: [f32; 2], offset: [f32; 2]) -> [f32; 2] {
    [p[0] + offset[0], p[1] + offset[1]]
}

/// `shape`, in viewport pixels, moved by `offset` pixels.
fn offset_shape(shape: gw_core::SelectionShape, offset: [f32; 2]) -> gw_core::SelectionShape {
    use gw_core::SelectionShape as S;
    if offset == [0.0, 0.0] {
        return shape;
    }
    let at = |p| offset_px(p, offset);
    match shape {
        S::Lasso(points) => S::Lasso(points.iter().map(|&p| at(p)).collect()),
        S::Rect { min, max } => S::Rect {
            min: at(min),
            max: at(max),
        },
        S::Capsule { a, b, radius } => S::Capsule {
            a: at(a),
            b: at(b),
            radius,
        },
        S::Click { at: p, behind } => S::Click { at: at(p), behind },
        // Not in the view: wherever the splats are.
        S::Attributes(_) | S::Shader(_) => shape,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3, Vec4};

    #[test]
    fn the_camera_moves_the_same_with_or_without_a_tool() {
        use egui::Modifiers as M;
        for tool in [false, true] {
            let drag = |left, middle, modifiers| camera_drag(left, middle, modifiers, tool);
            assert_eq!(drag(false, true, M::NONE), Some(CameraDrag::Orbit));
            assert_eq!(drag(false, true, M::SHIFT), Some(CameraDrag::Pan));
            assert_eq!(drag(false, true, M::COMMAND), Some(CameraDrag::Zoom));
            assert_eq!(drag(true, false, M::ALT), Some(CameraDrag::Orbit));
            assert_eq!(drag(true, false, M::ALT | M::SHIFT), Some(CameraDrag::Pan));
            assert_eq!(
                drag(true, false, M::ALT | M::COMMAND),
                Some(CameraDrag::Zoom)
            );
            assert_eq!(drag(false, false, M::NONE), None);
        }
        // With a tool active the left button is the tool's, modifiers and all.
        for modifiers in [M::NONE, M::SHIFT, M::COMMAND, M::SHIFT | M::COMMAND] {
            assert_eq!(camera_drag(true, false, modifiers, true), None);
        }
    }

    #[test]
    fn inverting_the_mouse_reverses_only_the_vertical_orbit() {
        let delta = egui::vec2(10.0, 20.0);
        let mut settings = NavigationSettings::default();
        let (yaw, pitch) = settings.orbit_angles(delta, 100.0);
        settings.invert_y = true;
        assert_eq!(settings.orbit_angles(delta, 100.0), (yaw, -pitch));
    }

    /// Pixel position (from `rect`'s or `render_rect`'s top left) of a
    /// view-space point.
    fn pixel(proj: Mat4, p: Vec3, size: egui::Vec2) -> egui::Vec2 {
        let clip = proj * Vec4::new(p.x, p.y, p.z, 1.0);
        let ndc = clip.truncate() / clip.w;
        egui::vec2((ndc.x + 1.0) * 0.5 * size.x, (1.0 - ndc.y) * 0.5 * size.y)
    }

    #[test]
    fn widened_projection_keeps_the_viewport_s_pixels() {
        let rect = egui::Rect::from_min_size(egui::pos2(300.0, 60.0), egui::vec2(800.0, 500.0));
        let render_rect =
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1400.0, 900.0));
        let points = [
            Vec3::new(0.0, 0.0, -5.0),
            Vec3::new(1.5, -0.7, -3.0),
            Vec3::new(-4.0, 2.0, -9.0),
        ];
        for proj in [
            glam::camera::rh::proj::directx::perspective(0.9, 1.6, 0.1, 100.0),
            glam::camera::rh::proj::directx::orthographic(-4.0, 4.0, -2.5, 2.5, 0.1, 100.0),
        ] {
            let wide = widen_projection(proj, rect, render_rect);
            for p in points {
                let inside = pixel(proj, p, rect.size()) + (rect.min - render_rect.min);
                let drawn = pixel(wide, p, render_rect.size());
                assert!((inside - drawn).length() < 1e-2, "{inside:?} vs {drawn:?}");
                // Depth doesn't change.
                let (a, b) = (proj * p.extend(1.0), wide * p.extend(1.0));
                assert!((a.z / a.w - b.z / b.w).abs() < 1e-6);
            }
        }
        assert_eq!(widen_projection(Mat4::IDENTITY, rect, rect), Mat4::IDENTITY);
    }
}
