//! The color seen in a circle of the viewport, for a tool that asked
//! ([`Request::Color`]): the scene is drawn once more, without what only the
//! viewport adds (tints, previews, the grid), and read back over a few frames
//! ([`gw_render::sample`]).
//!
//! [`Request::Color`]: gw_plugin_api::Request::Color

use std::collections::VecDeque;

use glam::Vec2;
use gw_plugin_api::{Answer, Asker, RequestId, ViewOutput, ViewRequest};
use gw_render::sample::ColorSample;
use gw_render::views::ShownScene;

use super::{GausswerkApp, SceneSplats};
use crate::viewport::{self, ViewportResources};

/// The color a tool asked for.
pub(super) struct Wanted {
    /// The circle, in viewport pixels.
    pub(super) at: [f32; 2],
    pub(super) radius: f32,
    /// As on screen, rather than the surfaces' own colors.
    pub(super) lit: bool,
    pub(super) asker: Asker,
    pub(super) id: RequestId,
}

/// The colors asked for and not answered yet.
#[derive(Default)]
pub(super) struct Sampling {
    /// To be drawn, one a frame, in the order asked.
    pub(super) waiting: VecDeque<Wanted>,
    /// Being read back, for whom: `None` once its plugin was taken out.
    reading: Vec<(ColorSample, Option<Asker>, RequestId)>,
}

impl Sampling {
    pub(super) fn is_busy(&self) -> bool {
        !self.waiting.is_empty() || !self.reading.is_empty()
    }

    /// Moves who the colors go to, once a plugin is taken out: the plugin's
    /// go to no one.
    #[cfg(feature = "wasm-plugins")]
    pub(super) fn forget(&mut self, gone: &gw_plugin_api::Unregistered) {
        for (_, asker, _) in &mut self.reading {
            *asker = asker.and_then(|a| gone.asker(a));
        }
        self.waiting
            .retain_mut(|wanted| match gone.asker(wanted.asker) {
                Some(now) => {
                    wanted.asker = now;
                    true
                }
                None => false,
            });
    }
}

impl GausswerkApp {
    /// Draws the scene for the next color waiting. Before the viewport's slot is filled, whose size and target it's
    /// drawn at: the viewport draws over it.
    pub(super) fn start_sample(&mut self, pixels_per_point: f32) {
        let Some(wanted) = self.sampling.waiting.pop_front() else {
            return;
        };
        match self.draw_sample(&wanted, pixels_per_point) {
            Some(sample) => {
                let reading = (sample, Some(wanted.asker), wanted.id);
                self.sampling.reading.push(reading);
            }
            // Outside the view, or there's no scene.
            None => self.answer(wanted.asker, wanted.id, Answer::Color(None)),
        }
    }

    fn draw_sample(&mut self, wanted: &Wanted, pixels_per_point: f32) -> Option<ColorSample> {
        self.session.document()?;
        let slot = self.viewport.slot.as_ref()?;
        let drawn =
            viewport::drawn_view(pixels_per_point, slot.rect, slot.render_rect, &self.camera);
        // As the viewport shows the splats, whose highest SH bands and filter
        // change their colors.
        let view = &self.session.shared.view_settings;
        let request = ViewRequest {
            mip_filter: view.mip_filter,
            max_sh_degree: view.max_sh_degree,
            ..ViewRequest::new(Vec::new(), ViewOutput::Shown { transparent: true })
        };
        let (mut frame, mut scene_frame) = self.shown_frames(&request, true);
        if !wanted.lit {
            frame.relight = None;
            frame.exposure = 1.0;
            let lighting = &mut scene_frame.lighting;
            lighting.unlit = true;
            lighting.exposure = 0.0;
            lighting.tone_mapping = gw_core::environment::ToneMapping::None;
        }
        self.send_splats(true);
        self.with_viewport(|viewport, rs| {
            let ViewportResources {
                renderer,
                splats,
                scene,
                target,
                ..
            } = viewport;
            let shown = ShownScene {
                renderer,
                splats: splats.as_mut().and_then(SceneSplats::whole),
                scene,
                frame: &frame,
                scene_frame: &scene_frame,
            };
            let center = Vec2::from(wanted.at) + Vec2::from(drawn.offset);
            ColorSample::start(
                &rs.device,
                &rs.queue,
                shown,
                drawn.camera(),
                target,
                center,
                wanted.radius,
            )
        })?
    }

    /// Hands out the colors that have been read back.
    pub(super) fn receive_sample(&mut self) {
        let Some(rs) = &self.render_state else {
            return;
        };
        let mut done = Vec::new();
        self.sampling.reading.retain_mut(|(sample, asker, id)| {
            let Some(color) = sample.poll(&rs.device) else {
                return true;
            };
            done.extend(asker.map(|asker| (asker, *id, color)));
            false
        });
        for (asker, id, color) in done {
            self.answer(asker, id, Answer::Color(color));
        }
    }
}
