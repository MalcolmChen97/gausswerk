//! The 3D viewport: camera input and the egui paint callback that draws the
//! meshes, background and splats.

use crate::walk::{Walk, WalkInput, WalkSettings};
use eframe::egui;
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use gw_core::SelectionMode;
use gw_render::{
    FrameParams, GpuSplats, LayerParams, Lighting, MeshDraw, OrbitCamera, SceneFrame,
    SceneRenderer, SelectionRequest, SplatRenderer, wgpu,
};

/// GPU state stored in egui-wgpu's `callback_resources` type map, which is the
/// only place a paint callback can reach long-lived GPU objects.
pub struct ViewportResources {
    pub renderer: SplatRenderer,
    pub splats: Option<GpuSplats>,
    /// Meshes, environment lighting and the background.
    pub scene: SceneRenderer,
}

/// User-facing render options, set from the View menu.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    /// Highest spherical-harmonic degree to render (0 = no view-dependent color).
    pub max_sh_degree: u32,
    /// Mip-Splatting 2D filter; see [`FrameParams::mip_filter`].
    pub mip_filter: bool,
    /// Gray out and tint locked splats so they stand out.
    pub tint_locked: bool,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            max_sh_degree: 3,
            mip_filter: false,
            tint_locked: true,
        }
    }
}

/// One frame's draw request. egui runs `prepare`/`paint` later, during rendering.
struct ViewportCallback {
    frame: FrameParams,
    scene: SceneFrame,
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
            } = res;
            scene.prepare(
                device,
                queue,
                encoder,
                &self.scene,
                renderer.occluder_layout(),
            );
            if let Some(splats) = splats {
                renderer.prepare(device, queue, encoder, splats, &self.frame);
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
            if let Some(splats) = &res.splats {
                res.renderer.paint(pass, splats, res.scene.occluder());
            }
        }
    }
}

/// Reserves the rest of `ui` for the viewport.
pub fn allocate(ui: &mut egui::Ui) -> egui::Response {
    ui.allocate_response(ui.available_size(), egui::Sense::click_and_drag())
}

/// Camera controls. Right button held: fly (mouse look, WASD to move, Q/E down/up,
/// Shift faster, Ctrl slower, scroll changes speed), or with Tab walk (gravity
/// and collisions; Space jumps, Ctrl crouches, E takes off, scroll scales the player). Middle
/// drag pans and the wheel zooms. Left drag orbits and Shift + left drag pans,
/// unless a tool is active: then the left button belongs to the tool and Alt +
/// left drag orbits.
pub fn navigate(
    ui: &egui::Ui,
    response: &egui::Response,
    camera: &mut OrbitCamera,
    tool_active: bool,
    walk: &mut Walk,
    walk_settings: &mut WalkSettings,
    doc: Option<&gw_core::Document>,
) {
    let height = response.rect.height().max(1.0);
    let (secondary_down, pointer_delta, modifiers, scroll, dt) = ui.input(|i| {
        (
            i.pointer.secondary_down(),
            i.pointer.delta(),
            i.modifiers,
            i.smooth_scroll_delta.y,
            i.stable_dt.min(0.1),
        )
    });

    walk.navigating = secondary_down && response.is_pointer_button_down_on();
    if walk.navigating {
        camera.look(pointer_delta.x * 0.004, pointer_delta.y * 0.004);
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
            }
            ui.ctx().request_repaint();
            return;
        }
        let dir = glam::Vec3::new(
            key(Key::D) - key(Key::A),
            key(Key::E) - key(Key::Q),
            key(Key::W) - key(Key::S),
        );
        if dir != glam::Vec3::ZERO {
            let boost = if modifiers.shift {
                4.0
            } else if modifiers.command {
                0.25
            } else {
                1.0
            };
            camera.fly(dir.normalize() * boost, dt);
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
        let speed = std::f32::consts::PI / height;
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
    pub lighting: Lighting,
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
    };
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
        tint_locked: settings.tint_locked,
        layers: extras.layers,
        selection_transform: extras.selection_transform,
        selection_lattice: extras.selection_lattice,
        pick: extras.pick,
        depth_range: extras.depth_range,
        mesh_occlusion: scene.is_active(),
    };
    egui_wgpu::Callback::new_paint_callback(rect, ViewportCallback { frame, scene }).into()
}
