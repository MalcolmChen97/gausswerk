//! The 3D viewport: camera input and the egui paint callback that draws splats.

use eframe::egui;
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use gw_render::{FrameParams, GpuSplats, OrbitCamera, SplatRenderer, wgpu};

/// GPU state stored in egui-wgpu's `callback_resources` type map, which is the
/// only place a paint callback can reach long-lived GPU objects.
pub struct ViewportResources {
    pub renderer: SplatRenderer,
    pub splats: Option<GpuSplats>,
}

/// One frame's draw request. egui runs `prepare`/`paint` later, during rendering.
struct SplatCallback {
    frame: FrameParams,
}

impl CallbackTrait for SplatCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = resources.get_mut::<ViewportResources>()
            && let Some(splats) = &mut res.splats
        {
            res.renderer.prepare(queue, encoder, splats, &self.frame);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        if let Some(res) = resources.get::<ViewportResources>()
            && let Some(splats) = &res.splats
        {
            res.renderer.paint(pass, splats);
        }
    }
}

/// Draws the viewport into the remaining space of `ui` and applies camera input.
/// `max_sh_degree` limits view-dependent color (0 = base color only).
pub fn show(ui: &mut egui::Ui, camera: &mut OrbitCamera, max_sh_degree: u32) {
    let (rect, response) =
        ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());

    // Left drag orbits; right/middle drag or shift + left drag pans.
    let delta = response.drag_delta();
    let height = rect.height().max(1.0);
    let pan = response.dragged_by(egui::PointerButton::Secondary)
        || response.dragged_by(egui::PointerButton::Middle)
        || (response.dragged_by(egui::PointerButton::Primary) && ui.input(|i| i.modifiers.shift));
    if pan {
        camera.pan(delta.x / height, delta.y / height);
    } else if response.dragged_by(egui::PointerButton::Primary) {
        let speed = std::f32::consts::PI / height;
        camera.orbit(delta.x * speed, delta.y * speed);
    }
    if response.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            camera.zoom((-scroll * 0.002).exp());
        }
    }

    let ppp = ui.ctx().pixels_per_point();
    let viewport_px = [rect.width() * ppp, rect.height() * ppp];
    let frame = FrameParams {
        view: camera.view_matrix(),
        proj: camera.projection_matrix(rect.width() / height),
        viewport_px,
        fov_y: camera.fov_y,
        max_sh_degree,
    };
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(
        rect,
        SplatCallback { frame },
    ));
}
