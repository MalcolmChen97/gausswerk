//! Finding the surface point at a pixel (splats or meshes, whichever is
//! nearer), read back from the GPU over a few frames: for turning the camera
//! to it (a middle click) or for a tool that asked ([`Request::Pick`]).
//!
//! [`Request::Pick`]: gw_plugin_api::Request::Pick

use eframe::egui;
use glam::{Mat4, Vec3};
use gw_plugin_api::{Answer, Asker, RequestId};
use gw_render::Projection;

use super::GausswerkApp;
use crate::viewport::ViewportResources;

/// The picks in flight and the camera turning to a focused point.
#[derive(Default)]
pub(super) struct Picking {
    /// The pick to request this frame (viewport pixels), sent with the
    /// viewport's paint.
    pub(super) request: Option<[f32; 2]>,
    /// The one being read back.
    pub(super) pending: Option<Pick>,
    /// A tool's pick waiting for `pending` to finish, and who asked.
    pub(super) queued: Option<([f32; 2], Asker, RequestId)>,
    /// The camera turning to a focused point.
    pub(super) focus: Option<FocusAnim>,
}

/// A pick, with the camera it was made from.
pub(super) struct Pick {
    pub(super) view: Mat4,
    pub(super) proj: Mat4,
    /// The pixel in normalized device coordinates.
    pub(super) ndc: glam::Vec2,
    /// The view depth of what the splats and the meshes show there, once
    /// each has been read back (`Some(None)`: nothing).
    pub(super) splat_depth: Option<Option<f32>>,
    pub(super) mesh_depth: Option<Option<f32>>,
    /// Who gets the point.
    pub(super) purpose: PickUse,
}

impl Pick {
    /// The world point at view depth `depth` along the ray through the
    /// pixel, perspective or orthographic.
    ///
    /// Solved in view space from the projection's entries rather than by
    /// unprojecting the far plane: with far ~10⁶ × near, the inverse loses
    /// `w` there to rounding, and some rays come out NaN, which the focus
    /// would put into the camera angles.
    pub(super) fn point_at(&self, depth: f32) -> Vec3 {
        let p = self.proj;
        let z = -depth;
        // Clip w at that depth: -z in perspective, 1 in orthographic.
        let w = p.z_axis.w * z + p.w_axis.w;
        let x = (self.ndc.x * w - p.z_axis.x * z - p.w_axis.x) / p.x_axis.x;
        let y = (self.ndc.y * w - p.z_axis.y * z - p.w_axis.y) / p.y_axis.y;
        self.view.inverse().transform_point3(Vec3::new(x, y, z))
    }
}

pub(super) enum PickUse {
    /// Turn the camera to it.
    Focus,
    /// A tool asked ([`Request::Pick`](gw_plugin_api::Request::Pick)):
    /// `None` once its plugin was taken out, whose point goes to no one.
    Asked(Option<Asker>, RequestId),
}

impl Picking {
    /// Moves who the picks on their way go to, once a plugin is taken out
    /// ([`gw_plugin_api::Unregistered`]): the plugin's go to no one.
    #[cfg(feature = "wasm-plugins")]
    pub(super) fn forget(&mut self, gone: &gw_plugin_api::Unregistered) {
        if let Some(Pick {
            purpose: PickUse::Asked(asker, _),
            ..
        }) = &mut self.pending
        {
            *asker = asker.and_then(|a| gone.asker(a));
        }
        self.queued =
            (self.queued.take()).and_then(|(px, asker, id)| Some((px, gone.asker(asker)?, id)));
    }
}

/// The camera turning to look at a picked point (or, in an orthographic view,
/// moving across to it).
pub(super) struct FocusAnim {
    pub(super) from: Vec3,
    pub(super) to: Vec3,
    pub(super) start: f64,
}

/// How long the camera takes to turn to a focused point, in seconds.
const FOCUS_SECONDS: f64 = 0.25;

impl GausswerkApp {
    /// Asks the GPU what's seen at `pos` (a point in the viewport), to turn
    /// the camera to it once the answer is back.
    pub(super) fn request_focus(&mut self, pos: egui::Pos2, pixels_per_point: f32) {
        let rect = self.viewport.rect;
        if self.picking.pending.is_some() || !rect.contains(pos) {
            return;
        }
        let px = (pos - rect.min) * pixels_per_point;
        self.request_pick([px.x, px.y], pixels_per_point, PickUse::Focus);
    }

    /// A tool's pick: started now, or once the one being read back is done.
    /// A newer one replaces one still waiting.
    pub(super) fn request_tool_pick(
        &mut self,
        px: [f32; 2],
        (asker, id): (Asker, RequestId),
        pixels_per_point: f32,
    ) {
        if self.picking.pending.is_some() {
            self.picking.queued = Some((px, asker, id));
        } else {
            self.request_pick(px, pixels_per_point, PickUse::Asked(Some(asker), id));
        }
    }

    /// Asks for the surface point at `px` (viewport pixels) with the
    /// current camera; [`Self::receive_pick`] hands it to `purpose`.
    pub(super) fn request_pick(&mut self, px: [f32; 2], pixels_per_point: f32, purpose: PickUse) {
        let size = self.viewport.rect.size() * pixels_per_point;
        self.picking.request = Some(px);
        let ndc = glam::Vec2::new(
            px[0] / size.x.max(1.0) * 2.0 - 1.0,
            1.0 - px[1] / size.y.max(1.0) * 2.0,
        );
        self.picking.pending = Some(Pick {
            view: self.camera.view_matrix(),
            proj: self.camera.projection_matrix(size.x / size.y.max(1.0)),
            ndc,
            splat_depth: None,
            mesh_depth: None,
            purpose,
        });
    }

    /// Hands out a pick once it has been read back, from the splats and the
    /// meshes both: starts turning the camera to it, or gives it to the tool
    /// that asked. Then starts a queued pick, if any.
    pub(super) fn receive_pick(&mut self, pixels_per_point: f32) {
        let Some(pick) = &mut self.picking.pending else {
            return;
        };
        if let Some(rs) = &self.render_state
            && let Some(res) = rs
                .renderer
                .write()
                .callback_resources
                .get_mut::<ViewportResources>()
        {
            if pick.splat_depth.is_none() {
                pick.splat_depth = match &mut res.splats {
                    Some(splats) => splats.sent_so_far().poll_pick(&rs.device),
                    None => Some(None),
                };
            }
            if pick.mesh_depth.is_none() {
                pick.mesh_depth = res.scene.poll_pick(&rs.device);
            }
        }
        let (Some(splat_depth), Some(mesh_depth)) = (pick.splat_depth, pick.mesh_depth) else {
            return;
        };
        let Some(pick) = self.picking.pending.take() else {
            return;
        };
        // Whichever is nearer.
        let depth = match (splat_depth, mesh_depth) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let point = depth
            .map(|depth| pick.point_at(depth))
            .filter(|p| p.is_finite());
        match (pick.purpose, point) {
            (PickUse::Focus, Some(point)) => {
                self.picking.focus = Some(FocusAnim {
                    from: self.camera.target,
                    to: point,
                    start: f64::NAN,
                });
            }
            (PickUse::Focus, None) => {
                self.say("Nothing solid under the cursor to focus on");
            }
            (PickUse::Asked(Some(asker), id), point) => self.answer(asker, id, Answer::Pick(point)),
            (PickUse::Asked(None, _), _) => {}
        }
        if let Some((px, asker, id)) = self.picking.queued.take() {
            self.request_pick(px, pixels_per_point, PickUse::Asked(Some(asker), id));
        }
    }

    /// Turns the camera a step towards the focused point.
    pub(super) fn animate_focus(&mut self, ctx: &egui::Context) {
        let Some(anim) = &mut self.picking.focus else {
            return;
        };
        let now = ctx.input(|i| i.time);
        if anim.start.is_nan() {
            anim.start = now;
        }
        let t = ((now - anim.start) / FOCUS_SECONDS).clamp(0.0, 1.0) as f32;
        // Ease in and out.
        let s = t * t * (3.0 - 2.0 * t);
        let target = anim.from.lerp(anim.to, s);
        match self.camera.projection {
            Projection::Perspective => self.camera.look_at_from_eye(target),
            // Turning would tilt a standard view; slide over to the point instead.
            Projection::Orthographic => self.camera.target = target,
        }
        if t >= 1.0 {
            self.picking.focus = None;
        } else {
            ctx.request_repaint();
        }
    }
}
