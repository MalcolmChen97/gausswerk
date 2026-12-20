//! Clicking points on the surface (splats or meshes), for tools like
//! Measure and Level: shows where a click lands and hands back the clicked
//! world points ([`SurfacePicker`]), or the points with the plane of the
//! surface around each ([`PlanePicker`]).

use glam::{Mat4, Vec3};
use gw_core::scene_setup::SceneMove;
use gw_plugin_api::egui::{self, Color32, Modifiers, Pos2, Stroke};
use gw_plugin_api::{Answer, Request, RequestId, ToolContext};

use crate::overlay::{label, to_screen};
use crate::plane::{FitError, Plane, SurfaceFit, fit_surface};

/// Follows the surface under the cursor and turns clicks into points. The
/// tool hands it the answers to its picks ([`Self::answered`]).
#[derive(Default)]
pub struct SurfacePicker {
    /// The surface under the cursor, and the pick finding it now.
    hover: Option<Vec3>,
    hover_pick: Option<RequestId>,
    /// Where the cursor was, and the camera's view, at the last hover pick.
    hover_at: Option<(Pos2, Mat4)>,
    /// A click's pick, with the keys held at the click.
    click_pick: Option<(RequestId, Modifiers)>,
    /// A click's point once it's found, for `update` to hand back.
    clicked: Option<(Vec3, Modifiers)>,
    /// The last click hit nothing solid.
    missed: bool,
}

impl SurfacePicker {
    /// Call every frame the tool is active. Returns a click's point once it
    /// has been found, with the keys held when it was made. Alt + click
    /// belongs to the camera, so it is left alone.
    pub fn update(&mut self, ctx: &mut ToolContext<'_>) -> Option<(Vec3, Modifiers)> {
        let (pointer, modifiers) = ctx.ui().input(|i| (i.pointer.latest_pos(), i.modifiers));
        let clicked = self.clicked.take();
        if ctx.response().clicked()
            && !modifiers.alt
            && self.click_pick.is_none()
            && let Some(pos) = ctx.response().interact_pointer_pos()
        {
            self.click_pick = Some((pick(ctx, pos), modifiers));
            self.hover_pick = None;
            self.hover_at = None;
        } else {
            self.track_hover(ctx, pointer);
        }
        clicked
    }

    /// Takes the answer to one of its picks: `false` if `id` isn't one.
    /// Call it from the tool's `answered`.
    pub fn answered(&mut self, id: RequestId, answer: &Answer) -> bool {
        let Some(point) = answer.pick() else {
            return false;
        };
        if self.hover_pick == Some(id) {
            self.hover = point;
            self.hover_pick = None;
        } else if let Some((asked, keys)) = self.click_pick
            && asked == id
        {
            self.missed = point.is_none();
            self.clicked = point.map(|p| (p, keys));
            self.click_pick = None;
        } else {
            return false;
        }
        true
    }

    /// The surface point under the cursor, if any.
    pub fn hover(&self) -> Option<Vec3> {
        self.hover
    }

    /// Whether [`Self::hover`] is up to date: no pick for a newer cursor
    /// position is still out.
    pub fn settled(&self) -> bool {
        self.hover_pick.is_none() && self.click_pick.is_none()
    }

    /// The scene moved under the cursor: find the hovered point again.
    pub fn moved(&mut self) {
        self.hover = None;
        self.hover_at = None;
    }

    /// Drops picks in progress (the tool was left).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Draws a ring on the hovered point, and a note after a click that hit
    /// nothing.
    pub fn draw(&self, ctx: &ToolContext<'_>, color: Color32) {
        if let Some(dot) = self
            .hover
            .and_then(|p| to_screen(&ctx.view(), ctx.response().rect, p))
        {
            ctx.painter()
                .circle_stroke(dot, 5.0, Stroke::new(1.5, color));
        }
        if self.missed
            && let Some(pos) = ctx.ui().input(|i| i.pointer.latest_pos())
        {
            label(
                ctx.painter(),
                pos + egui::vec2(0.0, 20.0),
                "Nothing solid there",
            );
        }
    }

    /// Starts or reads back the pick under the cursor. One at a time, each
    /// asked once the last has answered: the app runs one pick at a time and
    /// a newer request replaces a waiting one, which then never answers, so
    /// asking on every move would get no answers until the cursor stops.
    /// Also waits while a click's pick is out, so as not to replace it.
    fn track_hover(&mut self, ctx: &mut ToolContext<'_>, pointer: Option<Pos2>) {
        let Some(pos) = pointer.filter(|_| ctx.response().contains_pointer()) else {
            self.hover = None;
            self.hover_at = None;
            return;
        };
        // Picked again only when the cursor or the camera moves.
        let view = ctx.view().view;
        let stale = self
            .hover_at
            .is_none_or(|(at, v)| at.distance(pos) > 0.5 || v != view);
        if self.click_pick.is_none() && self.hover_pick.is_none() && stale {
            self.hover_pick = Some(pick(ctx, pos));
            self.hover_at = Some((pos, view));
        }
    }
}

/// Asks for the surface point at `pos` (a point on screen).
fn pick(ctx: &mut ToolContext<'_>, pos: Pos2) -> RequestId {
    let id = RequestId::new();
    let at = ctx.to_viewport_px(pos);
    ctx.ask(id, Request::Pick { at });
    id
}

/// A clicked surface point, with the plane of the surface around it
/// ([`PlanePicker`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfacePoint {
    /// Moved onto the fitted surface when there is a fit (a click on fuzzy
    /// splats lands a little in front of or behind it), else as picked.
    pub point: Vec3,
    pub fit: Result<SurfaceFit, FitError>,
    /// Where the camera was at the click, to tell a surface's front.
    pub eye: Vec3,
}

impl SurfacePoint {
    /// The fitted plane, if any.
    pub fn plane(&self) -> Option<Plane> {
        self.fit.ok().map(|f| f.plane)
    }

    /// Where `scene_move` takes the point (e.g. after Set length).
    pub fn moved(&self, scene_move: &SceneMove) -> Self {
        Self {
            point: scene_move.point(self.point),
            fit: self.fit.map(|f| SurfaceFit {
                plane: scene_move.plane(f.plane),
                radius: f.radius * scene_move.scale,
                ..f
            }),
            eye: scene_move.point(self.eye),
        }
    }
}

/// The plane clicked `points` make: the plane fitted around the first one
/// while there are fewer than three, else the plane through them all.
/// `Err` says what's wrong, e.g. for a label.
pub fn plane_of(points: &[SurfacePoint]) -> Result<Plane, &'static str> {
    match points {
        [] => Err("Click a flat surface"),
        [first] | [first, _] => first.fit.map(|f| f.plane).map_err(FitError::message),
        _ => {
            let at: Vec<Vec3> = points.iter().map(|p| p.point).collect();
            Plane::through(&at).ok_or("Spread the points out")
        }
    }
}

/// Like [`SurfacePicker`], and each click also finds the plane of the
/// surface around it ([`crate::plane::fit_surface`]), within
/// [`Self::radius`] points on screen of the click. For tools that need a
/// surface's direction, not just a point: Measure's From plane, Level.
pub struct PlanePicker {
    surface: SurfacePicker,
    /// How far around a click the surface is fitted, in points on screen.
    pub radius: f32,
}

impl Default for PlanePicker {
    fn default() -> Self {
        Self {
            surface: SurfacePicker::default(),
            radius: 25.0,
        }
    }
}

impl PlanePicker {
    /// Call every frame the tool is active. Returns a click's point and
    /// the plane around it once found, with the keys held at the click.
    pub fn update(&mut self, ctx: &mut ToolContext<'_>) -> Option<(SurfacePoint, Modifiers)> {
        let (point, keys) = self.surface.update(ctx)?;
        let eye = ctx.view().view.inverse().w_axis.truncate();
        let fit = match world_radius(ctx, point, self.radius) {
            Some(radius) => fit_surface(ctx.document(), point, radius),
            None => Err(FitError::TooFew),
        };
        let snapped = fit.map_or(point, |f| f.plane.point);
        Some((
            SurfacePoint {
                point: snapped,
                fit,
                eye,
            },
            keys,
        ))
    }

    /// The surface point under the cursor, if any (not fitted).
    pub fn hover(&self) -> Option<Vec3> {
        self.surface.hover()
    }

    /// See [`SurfacePicker::answered`].
    pub fn answered(&mut self, id: RequestId, answer: &Answer) -> bool {
        self.surface.answered(id, answer)
    }

    /// See [`SurfacePicker::moved`].
    pub fn moved(&mut self) {
        self.surface.moved();
    }

    /// Drops picks in progress (the tool was left).
    pub fn reset(&mut self) {
        self.surface.reset();
    }

    /// Draws the hovered point with the area a click would fit around it.
    pub fn draw(&self, ctx: &ToolContext<'_>, color: Color32) {
        self.surface.draw(ctx, color);
        if let Some(dot) = self
            .hover()
            .and_then(|p| to_screen(&ctx.view(), ctx.response().rect, p))
        {
            ctx.painter().circle_stroke(
                dot,
                self.radius,
                Stroke::new(1.0, color.gamma_multiply(0.5)),
            );
        }
    }

    /// The fit radius setting.
    pub fn radius_ui(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::DragValue::new(&mut self.radius)
                .range(4.0..=200.0)
                .speed(0.5)
                .max_decimals(0)
                .prefix("Fit area ")
                .suffix(" pt"),
        )
        .on_hover_text(
            "How far around a click the surface is fitted to find its plane (the ring \
             around the cursor). Bigger averages out more noise; smaller fits small patches.",
        );
    }
}

/// `points` on screen as a world-space length at `at` (or `None` if `at`
/// can't be seen).
fn world_radius(ctx: &ToolContext<'_>, at: Vec3, points: f32) -> Option<f32> {
    // A short step along the camera's right, measured on screen.
    let right = ctx.view().view.inverse().x_axis.truncate().normalize();
    let step = ctx.camera().distance.max(1e-6) * 0.01;
    let rect = ctx.response().rect;
    let a = to_screen(&ctx.view(), rect, at)?;
    let b = to_screen(&ctx.view(), rect, at + right * step)?;
    let per_unit = a.distance(b) / step;
    (per_unit > 1e-9).then(|| points / per_unit)
}
