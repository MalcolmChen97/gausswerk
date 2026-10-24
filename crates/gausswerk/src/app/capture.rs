//! Environment capture: lighting meshes with the captured scene itself, as
//! seen from the middle of the meshes ([`gw_render::probe`]).

use std::sync::Arc;

use eframe::egui;
use glam::Mat3;
use gw_render::FrameParams;
use gw_render::probe::ProbeCapture;

use super::{GausswerkApp, edit};
use crate::viewport::ViewportResources;

/// Size of each cube face, in pixels.
const FACE_SIZE: u32 = 256;
/// Width of the equirectangular result.
const IMAGE_WIDTH: u32 = 1024;

/// A capture in progress.
pub(super) struct EnvironmentCapture {
    probe: ProbeCapture,
    /// How the base environment was turned when the capture started.
    base_rotation: Mat3,
}

impl EnvironmentCapture {
    pub(super) fn progress(&self) -> f32 {
        self.probe.progress()
    }
}

impl GausswerkApp {
    /// Starts capturing the environment from the middle of the visible
    /// meshes (or the camera's target without any).
    pub(super) fn start_environment_capture(&mut self) {
        let (Some(doc), Some(rs)) = (&self.document, &self.render_state) else {
            return;
        };
        let center = doc
            .mesh_bounds(None)
            .map_or(self.camera.target, |(lo, hi)| (lo + hi) * 0.5);
        let renderer = rs.renderer.read();
        let Some(res) = renderer.callback_resources.get::<ViewportResources>() else {
            return;
        };
        match ProbeCapture::new(&rs.device, &res.renderer, center, FACE_SIZE) {
            Ok(probe) => {
                self.environment_capture = Some(EnvironmentCapture {
                    probe,
                    base_rotation: self.lighting.to_render(self.camera.up).environment_rotation,
                });
                self.status = "Capturing the environment…".into();
            }
            Err(e) => self.status = format!("Can't capture the environment: {e}"),
        }
    }

    /// Advances a capture in progress; once all of it is in, it becomes the
    /// environment map.
    pub(super) fn step_environment_capture(&mut self, ctx: &egui::Context) {
        let (Some(capture), Some(doc), Some(rs)) = (
            &mut self.environment_capture,
            &self.document,
            &self.render_state,
        ) else {
            self.environment_capture = None;
            return;
        };
        // Only the captured splat layers: not ones added to the scene.
        let mut layers = edit::layer_params(doc, &[]);
        for (params, layer) in layers.iter_mut().zip(&doc.layers) {
            params.visible &= layer.contact_shadows.captured;
        }
        let frame = FrameParams {
            view: glam::Mat4::IDENTITY,
            proj: glam::Mat4::IDENTITY,
            viewport_px: [1.0; 2],
            max_sh_degree: self.view_settings.max_sh_degree,
            mip_filter: self.view_settings.mip_filter,
            selection: None,
            selection_preview: None,
            tint_locked: false,
            layers,
            selection_transform: None,
            selection_lattice: None,
            pick: None,
            depth_range: None,
            paint_preview: None,
            tint_selected: false,
            only_selected: false,
            rings: false,
            mesh_occlusion: false,
            exposure: 1.0,
            relight: None,
            split_plane: None,
        };
        let done = {
            let mut renderer = rs.renderer.write();
            let Some(ViewportResources {
                renderer, splats, ..
            }) = renderer.callback_resources.get_mut::<ViewportResources>()
            else {
                return;
            };
            let Some(splats) = splats else {
                self.environment_capture = None;
                self.status = "Nothing to capture: there are no splats.".into();
                return;
            };
            capture
                .probe
                .step(&rs.device, &rs.queue, renderer, splats, &frame)
        };
        ctx.request_repaint();
        if !done {
            return;
        }

        let capture = self.environment_capture.take().expect("checked above");
        let base = match &self.environment_base {
            Some(image) => Arc::clone(image),
            None => Arc::new(gw_render::scene::default_sky()),
        };
        // Stored with the scene's up axis as +Y and no turn of its own.
        let world_to_env = Mat3::from_quat(self.camera.up.to_y_up());
        let image = capture.probe.into_image(
            "Captured from the splats",
            IMAGE_WIDTH,
            world_to_env,
            &base,
            capture.base_rotation,
        );
        self.lighting.environment_rotation = 0.0;
        self.use_environment(Some(Arc::new(image)));
    }
}
