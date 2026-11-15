//! Environment capture: lighting meshes with the captured scene itself, as
//! seen from the middle of the meshes ([`gw_render::probe`]).

use std::sync::Arc;

use eframe::egui;
use glam::Mat3;
use gw_plugin_api::{JobHandle, JobOutcome};
use gw_render::FrameParams;
use gw_render::probe::ProbeCapture;

use super::toasts::Notice;
use super::{GausswerkApp, edit};
use crate::viewport::ViewportResources;

/// Size of each cube face, in pixels.
const FACE_SIZE: u32 = 256;
/// Width of the equirectangular result.
const IMAGE_WIDTH: u32 = 1024;

/// The environment the scene is lit with, beyond the map itself (that's
/// `shared.environment`, which plugins see).
#[derive(Default)]
pub(super) struct EnvironmentState {
    /// The environment loaded (or the default sky), which shows where an
    /// environment captured from the splats has no splats.
    pub(super) base: Option<Arc<gw_core::environment::HdrImage>>,
    /// A capture from the splats in progress.
    pub(super) capture: Option<EnvironmentCapture>,
    /// The environment map's irradiance, for relighting splats.
    pub(super) irradiance: crate::lighting::IrradianceCache,
    pub(super) shadow_region: crate::lighting::ShadowRegion,
}

/// A capture in progress ([`gw_plugin_api::ToolAction::CaptureEnvironment`]).
pub(super) struct EnvironmentCapture {
    probe: ProbeCapture,
    /// How the base environment was turned when the capture started.
    base_rotation: Mat3,
    /// Follows it for whoever asked.
    handle: JobHandle,
}

impl GausswerkApp {
    /// Starts capturing the environment from the middle of the visible
    /// meshes (or the camera's target without any).
    pub(super) fn start_environment_capture(&mut self, handle: JobHandle) {
        let (Some(doc), Some(rs)) = (&self.document, &self.render_state) else {
            handle.finish(JobOutcome::Failed("Nothing to capture.".into()));
            return;
        };
        if self.environment.capture.is_some() {
            handle.finish(JobOutcome::Failed("A capture is running already.".into()));
            return;
        }
        let center = doc
            .mesh_bounds(None)
            .map_or(self.camera.target, |(lo, hi)| (lo + hi) * 0.5);
        let renderer = rs.renderer.read();
        let Some(res) = renderer.callback_resources.get::<ViewportResources>() else {
            handle.finish(JobOutcome::Failed("The viewport isn't set up yet.".into()));
            return;
        };
        match ProbeCapture::new(&rs.device, &res.renderer, center, FACE_SIZE) {
            Ok(probe) => {
                let lighting = crate::lighting::to_render(&self.shared.lighting, self.camera.up);
                self.environment.capture = Some(EnvironmentCapture {
                    probe,
                    base_rotation: lighting.environment_rotation,
                    handle,
                });
                self.status = "Capturing the environment…".into();
            }
            Err(e) => {
                let message = format!("Can't capture the environment: {e}");
                // `notify` would borrow all of `self`, and the renderer
                // still is: its two fields are set apart instead.
                self.status = message.clone();
                self.toasts.push(Notice::Error, message.clone());
                handle.finish(JobOutcome::Failed(message));
            }
        }
    }

    /// Advances a capture in progress; once all of it is in, it becomes the
    /// environment map.
    pub(super) fn step_environment_capture(&mut self, ctx: &egui::Context) {
        let cancelled = self
            .environment
            .capture
            .as_ref()
            .is_some_and(|c| c.handle.progress().is_cancelled());
        if cancelled && let Some(capture) = self.environment.capture.take() {
            capture.handle.finish(JobOutcome::Cancelled);
            return;
        }
        let (Some(capture), Some(doc), Some(rs)) = (
            &mut self.environment.capture,
            &self.document,
            &self.render_state,
        ) else {
            if let Some(capture) = self.environment.capture.take() {
                capture.handle.finish(JobOutcome::Cancelled);
            }
            return;
        };

        // Only the captured splat layers: not ones added to the scene.
        let mut layers = edit::layer_params(doc, &[]);
        for (params, layer) in layers.iter_mut().zip(doc.layers()) {
            params.visible &= layer.contact_shadows.captured;
        }
        let frame = FrameParams {
            view: glam::Mat4::IDENTITY,
            proj: glam::Mat4::IDENTITY,
            viewport_px: [1.0; 2],
            max_sh_degree: self.shared.view_settings.max_sh_degree,
            mip_filter: self.shared.view_settings.mip_filter,
            selection: None,
            selection_preview: None,
            tint_locked: false,
            layers,
            selection_transform: None,
            selection_lattice: None,
            selection_soft: None,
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
            colors: None,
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
                let message = "Nothing to capture: there are no splats.";
                capture.handle.finish(JobOutcome::Failed(message.into()));
                self.environment.capture = None;
                self.status = message.into();
                self.toasts.push(Notice::Error, message);
                return;
            };
            let done = capture
                .probe
                .step(&rs.device, &rs.queue, renderer, splats, &frame);
            let _ = capture.handle.progress().set(capture.probe.progress());
            done
        };
        ctx.request_repaint();
        if !done {
            return;
        }

        let capture = self.environment.capture.take().expect("checked above");
        let base = match &self.environment.base {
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
        self.shared.lighting.environment_rotation = 0.0;
        self.use_environment(Some(Arc::new(image)));
        capture.handle.finish(JobOutcome::Done(
            "Captured the environment from the splats.".into(),
        ));
    }
}
