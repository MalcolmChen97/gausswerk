//! What plugins ask the GPU to work out and read back over a few frames:
//! histograms of the splats' attributes and a value per splat. And the
//! errors of their shaders, which only show once the GPU compiles them.

use eframe::egui;
use gw_core::ShaderValues;
use gw_core::attributes::HistogramRequest;
use gw_plugin_api::ValuesHandle;

use super::GausswerkApp;
use super::toasts::Notice;
use crate::viewport::ViewportResources;

/// The requests waiting to go out with the viewport's paint, or out.
#[derive(Default)]
pub(super) struct Readbacks {
    /// Histograms a panel asked for this frame (`shared.histograms`: the
    /// last ones counted).
    histograms: Option<HistogramRequest>,
    /// A plugin's per-splat values waiting their turn
    /// ([`gw_plugin_api::ToolAction::ComputeValues`]).
    values: Option<(ShaderValues, ValuesHandle)>,
    /// The ones the GPU works on.
    values_waiting: Option<ValuesHandle>,
}

impl Readbacks {
    pub(super) fn ask_histograms(&mut self, request: HistogramRequest) {
        self.histograms = Some(request);
    }

    /// Queues values to work out; one still waiting its turn is replaced.
    pub(super) fn ask_values(&mut self, shader: ShaderValues, handle: ValuesHandle) {
        if let Some((_, replaced)) = self.values.replace((shader, handle)) {
            replaced.finish(Err("Replaced by a newer request.".into()));
        }
    }

    /// The histograms to count this frame.
    pub(super) fn take_histograms(&mut self) -> Option<HistogramRequest> {
        self.histograms.take()
    }

    /// The values request to send to the GPU this frame, if none is out.
    pub(super) fn next_values(&mut self) -> Option<ShaderValues> {
        if self.values_waiting.is_some() {
            return None;
        }
        let (shader, handle) = self.values.take()?;
        self.values_waiting = Some(handle);
        Some(shader)
    }
}

impl GausswerkApp {
    /// Shows why a plugin's shader filter or colors didn't compile, if one didn't
    /// (the whole message goes to the log).
    pub(super) fn receive_filter_error(&mut self) {
        let Some(rs) = &self.render_state else {
            return;
        };
        let renderer = rs.renderer.read();
        let Some(error) = renderer
            .callback_resources
            .get::<ViewportResources>()
            .and_then(|res| res.renderer.take_filter_error())
        else {
            return;
        };
        log::warn!("plugin shader: {error}");
        let first = error.lines().next().unwrap_or_default();
        let message = format!("A plugin's shader doesn't compile: {first} (details in the log)");
        // Not `notify`, which would borrow all of `self` while the renderer
        // (holding `error`) still is.
        self.status = message.clone();
        self.toasts.push(Notice::Error, message);
    }

    /// Takes histograms the GPU has read back, for panels to show.
    pub(super) fn receive_histograms(&mut self, ctx: &egui::Context) {
        let Some((histograms, pending)) = self.with_gpu_splats(|splats, rs| {
            (
                splats.poll_histograms(&rs.device),
                splats.histograms_pending(),
            )
        }) else {
            return;
        };
        if histograms.is_some() {
            self.shared.histograms = histograms;
        }
        if pending {
            // Keep polling the readback even if nothing else moves.
            ctx.request_repaint();
        }
    }

    /// Hands the values the GPU worked out to whoever asked. The request
    /// went out with last frame's drawing; if the splats it went to are gone
    /// (or there were none), it says so.
    pub(super) fn receive_values(&mut self, ctx: &egui::Context) {
        if self.readbacks.values_waiting.is_none() {
            return;
        }
        let polled = self.with_gpu_splats(|splats, rs| {
            (splats.poll_values(&rs.device), splats.values_pending())
        });
        let answer = match polled {
            Some((Some(answer), _)) => answer,
            Some((None, true)) => {
                // Keep polling the readback even if nothing else moves.
                ctx.request_repaint();
                return;
            }
            _ => Err("The splats changed before the values came back.".into()),
        };
        if let Some(handle) = self.readbacks.values_waiting.take() {
            handle.finish(answer);
        }
    }
}
