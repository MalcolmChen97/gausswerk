//! Lattice deformation: bend the selection with a cage of control points.
//!
//! A lattice is fitted around the selection. Dragging its points bends the
//! selected splats, previewed live on the GPU. Enter (or switching tools)
//! applies the result as one undoable edit; Escape drops it. Until then, undo
//! and redo step through the point moves.

use glam::{Vec3, Vec4Swizzles as _};
use gw_core::lattice::{Interpolation, Lattice, MAX_RESOLUTION};
use gw_core::{Document, Edit, Named};

/// The lattice's edit's name in the history.
const DEFORM: &str = "Lattice Deform";
use gw_plugin_api::egui::{self, Color32, Pos2, Rect, Shape, Stroke};
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoMode, GizmoOrientation, GizmoVisuals,
};
use gw_plugin_api::{
    CommandAction, EditorContext, Notice, Role, SharedOptions, Tool, ToolContext, ToolKey,
    ViewInfo, glam, gw_core, icons,
};
use gw_plugin_kit::widgets::{self, value_line};

use gw_plugin_kit::gizmo::{gizmo_transform, matrix, row_matrix};

/// The Lattice plugin.
pub struct LatticePlugin;

impl gw_plugin_api::Plugin for LatticePlugin {
    fn name(&self) -> &str {
        "Lattice"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(LatticeTool::default());
    }
}

/// How close (in points) the pointer must be to grab a control point.
const PICK_RADIUS: f32 = 9.0;
const POINT_RADIUS: f32 = 4.5;
const PICKED: Color32 = Color32::from_rgb(255, 170, 30);
const BAND: Color32 = Color32::from_rgb(255, 200, 30);

/// What the gizmo on the picked points does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GizmoKind {
    Off,
    Move,
    Rotate,
    Scale,
}

impl GizmoKind {
    const ALL: [Self; 4] = [Self::Off, Self::Move, Self::Rotate, Self::Scale];

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Move => "Move",
            Self::Rotate => "Rotate",
            Self::Scale => "Scale",
        }
    }

    fn mode(self) -> Option<GizmoModeKind> {
        match self {
            Self::Off => None,
            Self::Move => Some(GizmoModeKind::Translate),
            Self::Rotate => Some(GizmoModeKind::Rotate),
            Self::Scale => Some(GizmoModeKind::Scale),
        }
    }
}

/// Bends the selection with a lattice of control points.
pub struct LatticeTool {
    /// Control points per axis for new lattices.
    resolution: [usize; 3],
    interpolation: Interpolation,
    gizmo_kind: GizmoKind,
    session: Option<Session>,
    drag: Option<Drag>,
    gizmo: Gizmo,
}

impl Default for LatticeTool {
    fn default() -> Self {
        Self {
            resolution: [3, 3, 3],
            interpolation: Interpolation::Smooth,
            gizmo_kind: GizmoKind::Move,
            session: None,
            drag: None,
            gizmo: Gizmo::default(),
        }
    }
}

/// A lattice around the current selection, possibly bent.
struct Session {
    lattice: Lattice,
    /// Picked control points, which move together.
    picked: Vec<bool>,
    /// The points before each step, for undo, and undone steps, for redo.
    undo: Vec<Vec<Vec3>>,
    redo: Vec<Vec<Vec3>>,
    /// The document revision and selection the lattice was made for.
    revision: u64,
    selected: usize,
    pivot: Vec3,
}

impl Session {
    fn edited(&self) -> bool {
        !self.lattice.is_rest()
    }

    /// Records a finished step that started from `before`.
    fn push_step(&mut self, before: Vec<Vec3>) {
        if before != self.lattice.points {
            self.undo.push(before);
            self.redo.clear();
        }
    }

    fn picked_centroid(&self) -> Option<Vec3> {
        let picked: Vec<Vec3> = self.picked_points().collect();
        (!picked.is_empty()).then(|| picked.iter().sum::<Vec3>() / picked.len() as f32)
    }

    fn picked_points(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.lattice
            .points
            .iter()
            .zip(&self.picked)
            .filter(|(_, picked)| **picked)
            .map(|(p, _)| *p)
    }

    /// Moves each picked point from where it was in `start`.
    fn move_picked(&mut self, start: &[Vec3], f: impl Fn(Vec3) -> Vec3) {
        for ((p, s), picked) in self.lattice.points.iter_mut().zip(start).zip(&self.picked) {
            if *picked {
                *p = f(*s);
            }
        }
    }
}

enum Drag {
    /// Dragging the picked points in the view plane: their positions at the
    /// start, the depth (NDC z) of the grabbed point, and where the drag began.
    Points {
        start: Vec<Vec3>,
        ndc_z: f32,
        from: Pos2,
        moved: bool,
    },
    /// Picking the points inside a rectangle that starts at `start`.
    Band { start: Pos2, mode: PickMode },
    /// Moving, rotating or scaling the picked points with the gizmo.
    Gizmo {
        start_points: Vec<Vec3>,
        start: Transform,
        now: Transform,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickMode {
    Set,
    Add,
    Subtract,
}

/// Where world point `p` appears in the viewport, and its NDC depth; `None`
/// if it is behind the camera.
fn project(view: &ViewInfo, rect: Rect, p: Vec3) -> Option<(Pos2, f32)> {
    let clip = view.proj * view.view * p.extend(1.0);
    if clip.w <= 1e-6 {
        return None;
    }
    let ndc = clip.xyz() / clip.w;
    let pos = egui::pos2(
        rect.left() + (ndc.x + 1.0) * 0.5 * rect.width(),
        rect.top() + (1.0 - ndc.y) * 0.5 * rect.height(),
    );
    Some((pos, ndc.z))
}

/// The world point under viewport position `pos`, at NDC depth `ndc_z`.
fn unproject(view: &ViewInfo, rect: Rect, pos: Pos2, ndc_z: f32) -> Vec3 {
    let x = (pos.x - rect.left()) / rect.width() * 2.0 - 1.0;
    let y = 1.0 - (pos.y - rect.top()) / rect.height() * 2.0;
    (view.proj * view.view)
        .inverse()
        .project_point3(Vec3::new(x, y, ndc_z))
}

/// The drag a press at `ptr` starts, picking as it does: on the `hovered`
/// point, moving the picked points once it is one of them (Shift toggles
/// it, Ctrl unpicks it, a plain press picks it alone); elsewhere, a band to
/// pick the points in.
fn press(
    session: &mut Session,
    projected: &[Option<(Pos2, f32)>],
    hovered: Option<usize>,
    ptr: Pos2,
    modifiers: egui::Modifiers,
) -> Option<Drag> {
    let Some(h) = hovered else {
        let mode = if modifiers.shift {
            PickMode::Add
        } else if modifiers.command {
            PickMode::Subtract
        } else {
            PickMode::Set
        };
        return Some(Drag::Band { start: ptr, mode });
    };
    if modifiers.shift {
        session.picked[h] ^= true;
    } else if modifiers.command {
        session.picked[h] = false;
    } else if !session.picked[h] {
        session.picked.fill(false);
        session.picked[h] = true;
    }
    let (_, ndc_z) = projected[h].filter(|_| session.picked[h])?;
    Some(Drag::Points {
        start: session.lattice.points.clone(),
        ndc_z,
        from: ptr,
        moved: false,
    })
}

/// Carries `drag` on to `pointer` (`down` while the button is): moves the
/// dragged points, or picks the points in the band when it's let go.
/// Returns the band to draw, and whether the drag is over.
fn drag_to(
    drag: &mut Drag,
    session: &mut Session,
    view: &ViewInfo,
    rect: Rect,
    projected: &[Option<(Pos2, f32)>],
    pointer: Option<Pos2>,
    down: bool,
) -> (Option<Rect>, bool) {
    match drag {
        Drag::Points {
            start,
            ndc_z,
            from,
            moved,
        } => {
            let ptr = pointer.unwrap_or(*from);
            // A click shouldn't nudge the points.
            *moved |= ptr.distance(*from) > 2.0;
            if *moved {
                let offset =
                    unproject(view, rect, ptr, *ndc_z) - unproject(view, rect, *from, *ndc_z);
                session.move_picked(start, |p| p + offset);
            }
            if !down {
                session.push_step(std::mem::take(start));
            }
            (None, !down)
        }
        Drag::Band { start, mode } => {
            let r = Rect::from_two_pos(*start, pointer.unwrap_or(*start));
            if !down {
                if *mode == PickMode::Set {
                    session.picked.fill(false);
                }
                for (picked, p) in session.picked.iter_mut().zip(projected) {
                    if p.is_some_and(|(pos, _)| r.contains(pos)) {
                        *picked = *mode != PickMode::Subtract;
                    }
                }
            }
            (Some(r.intersect(rect)), !down)
        }
        Drag::Gizmo { .. } => (None, false),
    }
}

/// The lattice's grid with its points on top (`hovered` one larger), then
/// the band being dragged.
fn lattice_shapes(
    session: &Session,
    projected: &[Option<(Pos2, f32)>],
    hovered: Option<usize>,
    band: Option<Rect>,
) -> Vec<Shape> {
    let mut shapes = Vec::new();
    let edge = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 130));
    for (a, b) in session.lattice.edges() {
        if let (Some((pa, _)), Some((pb, _))) = (projected[a], projected[b]) {
            shapes.push(Shape::line_segment([pa, pb], edge));
        }
    }
    for (i, p) in projected.iter().enumerate() {
        let Some((pos, _)) = p else {
            continue;
        };
        let hot = hovered == Some(i);
        let fill = if session.picked[i] {
            PICKED
        } else if hot {
            Color32::WHITE
        } else {
            Color32::from_gray(200)
        };
        let radius = if hot {
            POINT_RADIUS + 1.5
        } else {
            POINT_RADIUS
        };
        shapes.push(Shape::circle_filled(*pos, radius, fill));
        shapes.push(Shape::circle_stroke(
            *pos,
            radius,
            Stroke::new(1.0, Color32::BLACK),
        ));
    }
    if let Some(r) = band {
        shapes.push(Shape::rect_filled(
            r,
            0.0,
            Color32::from_rgba_unmultiplied(255, 200, 30, 20),
        ));
        shapes.push(Shape::rect_stroke(
            r,
            0.0,
            Stroke::new(1.0, BAND),
            egui::StrokeKind::Inside,
        ));
    }
    shapes
}

impl LatticeTool {
    /// The lattice's edit, if a lattice is bent. Ends the session.
    fn pending_edit(&mut self) -> Option<Edit> {
        self.drag = None;
        if !self.session.as_ref().is_some_and(Session::edited) {
            return None;
        }
        let session = self.session.take()?;
        Some(Edit::Deform {
            lattice: session.lattice,
        })
    }

    /// Puts all points back, as one undoable step. Returns `false` if they
    /// already were.
    fn reset(&mut self) -> bool {
        self.drag = None;
        let Some(s) = &mut self.session else {
            return false;
        };
        if !s.edited() {
            return false;
        }
        // Computed first: the `&mut` argument below is borrowed before the
        // other arguments are evaluated.
        let rest = s.lattice.rest_points();
        let before = std::mem::replace(&mut s.lattice.points, rest);
        s.push_step(before);
        true
    }

    /// Keeps the lattice in step with the document: a new one is fitted
    /// whenever the selection changes, except that a bent lattice survives
    /// edits that leave the selection as it was.
    fn sync(&mut self, ctx: &ToolContext<'_>) {
        let (doc, target) = (ctx.document(), ctx.target());
        // Local: a cage turned to the selection's own axes, which fits a
        // tilted patch more snugly than a world-aligned box.
        let rotation = ctx.transform().axes(&target);
        if target.selected == 0 {
            self.session = None;
            self.drag = None;
            return;
        }
        if let Some(s) = &mut self.session {
            let tolerance = 1e-5 * (1.0 + target.pivot.length());
            let same_selection =
                s.selected == target.selected && s.pivot.abs_diff_eq(target.pivot, tolerance);
            if s.edited() && same_selection {
                s.revision = doc.revision();
                return;
            }
            if !s.edited()
                && s.revision == doc.revision()
                && s.lattice.resolution() == self.resolution
                && s.lattice.rotation == rotation
            {
                return;
            }
        }
        let Some((min, max)) = doc.selection_bounds_in(rotation) else {
            self.session = None;
            return;
        };
        let lattice = Lattice::around(min, max, rotation, self.resolution, self.interpolation);
        self.session = Some(Session {
            picked: vec![false; lattice.points.len()],
            lattice,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: doc.revision(),
            selected: target.selected,
            pivot: target.pivot,
        });
        self.drag = None;
    }

    /// The gizmo on the picked points. Returns `true` while it has the mouse.
    fn update_gizmo(&mut self, ctx: &mut ToolContext<'_>, down: bool) -> bool {
        let (Some(kind), Some(session)) = (self.gizmo_kind.mode(), &mut self.session) else {
            return false;
        };
        if matches!(self.drag, Some(Drag::Points { .. } | Drag::Band { .. })) {
            return false;
        }
        let Some(centroid) = session.picked_centroid() else {
            return false;
        };
        self.gizmo.update_config(GizmoConfig {
            view_matrix: row_matrix(ctx.view().view),
            projection_matrix: row_matrix(ctx.view().proj),
            viewport: ctx.response().rect,
            modes: GizmoMode::all_from_kind(kind),
            // Along the lattice's own axes.
            orientation: GizmoOrientation::Local,
            pixels_per_point: ctx.ui().ctx().pixels_per_point(),
            visuals: GizmoVisuals {
                gizmo_size: 70.0,
                ..Default::default()
            },
            ..Default::default()
        });
        let current = match &self.drag {
            Some(Drag::Gizmo { now, .. }) => *now,
            _ => gizmo_transform(centroid, session.lattice.rotation),
        };
        let busy = match gw_plugin_kit::gizmo::interact(&mut self.gizmo, ctx, &[current]) {
            Some((_, new)) => {
                let now = new[0];
                let (start_points, start) = match self.drag.take() {
                    Some(Drag::Gizmo {
                        start_points,
                        start,
                        ..
                    }) => (start_points, start),
                    _ => (session.lattice.points.clone(), current),
                };
                let delta = matrix(&now) * matrix(&start).inverse();
                session.move_picked(&start_points, |p| delta.transform_point3(p));
                self.drag = Some(Drag::Gizmo {
                    start_points,
                    start,
                    now,
                });
                true
            }
            None if down && matches!(self.drag, Some(Drag::Gizmo { .. })) => true,
            None => {
                if let Some(Drag::Gizmo { start_points, .. }) = self.drag.take() {
                    session.push_step(start_points);
                }
                false
            }
        };
        busy || self.gizmo.is_focused()
    }
}

impl Tool for LatticeTool {
    fn name(&self) -> &str {
        "Lattice"
    }

    fn keywords(&self) -> &[&str] {
        &["deform", "warp", "bend", "cage", "free-form"]
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::T)
    }

    fn shared_options(&self) -> SharedOptions {
        SharedOptions {
            orientation: true,
            ..SharedOptions::NONE
        }
    }

    fn icon(&self) -> &str {
        icons::GRID_NINE
    }

    fn role(&self) -> Role {
        Role::Transform
    }

    fn description(&self) -> Option<&str> {
        Some("Bends the selection by moving the points of a cage around it.")
    }

    fn hint(&self) -> Option<String> {
        Some(
            "Drag a point: bend the selection · Click: pick a point · Shift+click: pick more · \
             Drag elsewhere: pick in a box"
                .into(),
        )
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![ToolKey::undo("step back")]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        let edited = self.session.as_ref().is_some_and(Session::edited);
        ui.horizontal(|ui| {
            ui.label("Gizmo");
            for kind in GizmoKind::ALL {
                let icon = match kind {
                    GizmoKind::Off => icons::CURSOR,
                    GizmoKind::Move => icons::ARROWS_OUT_CARDINAL,
                    GizmoKind::Rotate => icons::ARROW_CLOCKWISE,
                    GizmoKind::Scale => icons::ARROWS_OUT,
                };
                let response =
                    widgets::icon_value(ui, &mut self.gizmo_kind, kind, icon, kind.label());
                if kind == GizmoKind::Off {
                    response.on_hover_text("No gizmo: drag the points in the view plane.");
                }
            }
        });
        ui.horizontal(|ui| {
            let unedited = (!edited).then_some("Move some of the lattice's points first.");
            if widgets::add_unless(ui, unedited, egui::Button::new("Reset"))
                .on_hover_text("Put every point back, keeping the lattice.")
                .clicked()
            {
                self.reset();
            }
            let no_lattice = self
                .session
                .is_none()
                .then_some("Select splats to put a lattice around first.");
            if widgets::add_unless(ui, no_lattice, egui::Button::new("Pick all"))
                .on_hover_text("Pick every point of the lattice, to move them together.")
                .clicked()
                && let Some(s) = &mut self.session
            {
                s.picked.fill(true);
            }
        });
        let d = Self::default();
        // Fixed while the lattice is bent: no reset then either.
        let points = if edited {
            self.resolution
        } else {
            d.resolution
        };
        value_line(
            ui,
            "Points",
            (&mut self.resolution, &points),
            &d.resolution.map(|n| n.to_string()).join(" × "),
            |ui, resolution| {
                ui.add_enabled_ui(!edited, |ui| {
                    let mut response = None::<egui::Response>;
                    for (i, (axis, n)) in ["X", "Y", "Z"].into_iter().zip(resolution).enumerate() {
                        let field = ui.add(
                            egui::DragValue::new(n)
                                .range(2..=MAX_RESOLUTION)
                                .prefix(format!("{axis} ")),
                        );
                        widgets::axis_stripe(ui, &field, i);
                        response = Some(match response {
                            Some(r) => r | field,
                            None => field,
                        });
                    }
                    response.expect("three fields")
                })
                .inner
                .on_hover_text("Control points per axis.")
                .on_disabled_hover_text("Apply or cancel the lattice to change its points.")
            },
        );
        value_line(
            ui,
            "Bend",
            (&mut self.interpolation, &d.interpolation),
            d.interpolation.label(),
            |ui, v| {
                let mut response = None::<egui::Response>;
                for interpolation in Interpolation::ALL {
                    let tip = match interpolation {
                        Interpolation::Smooth => {
                            "Every point pulls on the whole lattice, bending it smoothly."
                        }
                        Interpolation::Linear => {
                            "Each point only moves the cells next to it; cell borders \
                             can show as creases."
                        }
                    };
                    let button = ui
                        .selectable_value(v, interpolation, interpolation.label())
                        .on_hover_text(tip);
                    response = Some(match response {
                        Some(r) => r | button,
                        None => button,
                    });
                }
                response.expect("an interpolation")
            },
        );
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let why_not = if self.session.is_none() {
            Some("Select splats to put a lattice around first.".to_owned())
        } else if !self.session.as_ref().is_some_and(Session::edited) {
            Some("Move some of the lattice's points first.".to_owned())
        } else {
            ctx.why_no_edit()
        };
        Some(CommandAction {
            hint: "Bend the selection as the lattice is bent".into(),
            why_not,
            ..CommandAction::new("Deform")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        if let Some(edit) = self.pending_edit() {
            ctx.edit(DEFORM, edit);
            ctx.notify(Notice::Done, "Deformed the selection");
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        self.sync(ctx);
        let rect = ctx.response().rect;
        if self.session.is_none() {
            ctx.painter().text(
                rect.center_top() + egui::vec2(0.0, 24.0),
                egui::Align2::CENTER_TOP,
                "Select splats to bend them with a lattice",
                egui::FontId::proportional(14.0),
                Color32::from_gray(220),
            );
            return;
        }

        let (pointer, pressed, down, modifiers) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                // Alt + left drag orbits the camera.
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
                i.modifiers,
            )
        });

        // Lattice shapes go under the gizmo, which draws itself as it updates.
        let slot = ctx.painter().add(Shape::Noop);
        let gizmo_busy = self.update_gizmo(ctx, down);

        let Some(session) = &mut self.session else {
            return;
        };
        session.lattice.interpolation = self.interpolation;
        let view = ctx.view();
        let projected: Vec<Option<(Pos2, f32)>> = session
            .lattice
            .points
            .iter()
            .map(|&p| project(&view, rect, p))
            .collect();
        let in_viewport = pointer.is_some_and(|p| rect.contains(p));
        let hovered = pointer
            .filter(|_| in_viewport && self.drag.is_none() && !gizmo_busy)
            .and_then(|ptr| {
                projected
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| Some((i, p.as_ref()?.0.distance(ptr))))
                    .filter(|(_, d)| *d <= PICK_RADIUS)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i)
            });

        if pressed
            && in_viewport
            && self.drag.is_none()
            && !gizmo_busy
            && let Some(ptr) = pointer
        {
            self.drag = press(session, &projected, hovered, ptr, modifiers);
        }
        let (band, finished) = match &mut self.drag {
            Some(drag) => drag_to(drag, session, &view, rect, &projected, pointer, down),
            None => (None, false),
        };
        if finished {
            self.drag = None;
        }

        if session.edited() {
            ctx.preview_lattice(session.lattice.clone());
        }
        match (&self.drag, hovered) {
            (Some(Drag::Points { .. }), _) => {
                ctx.ui().ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            (None, Some(_)) => ctx.ui().ctx().set_cursor_icon(egui::CursorIcon::Grab),
            _ => {}
        }

        let shapes = lattice_shapes(session, &projected, hovered, band);
        ctx.painter().set(slot, Shape::Vec(shapes));
    }

    fn deactivate(&mut self) {
        self.drag = None;
    }

    fn cancel_drag(&mut self, ctx: &mut ToolContext<'_>) {
        // Dragged points go back where they were.
        if let Some(
            Drag::Points { start, .. }
            | Drag::Gizmo {
                start_points: start,
                ..
            },
        ) = self.drag.take()
            && let Some(s) = &mut self.session
        {
            s.lattice.points = start;
        }
        // A new gizmo forgets the handle it had; it only takes one again
        // when the button goes down. The press it had began long ago, and
        // the rest of it does nothing else in `update`.
        self.gizmo = Gizmo::default();
        self.update(ctx);
    }

    fn take_pending(&mut self, doc: &Document) -> Option<Named> {
        self.pending_edit()
            .map(|edit| Named::new(DEFORM, edit, doc))
    }

    fn cancel(&mut self) -> bool {
        self.reset()
    }

    fn undo(&mut self) -> bool {
        let Some(s) = &mut self.session else {
            return false;
        };
        if self.drag.is_some() {
            // Mid-drag: finish it first.
            return true;
        }
        let Some(before) = s.undo.pop() else {
            return false;
        };
        s.redo
            .push(std::mem::replace(&mut s.lattice.points, before));
        true
    }

    fn redo(&mut self) -> bool {
        let Some(s) = &mut self.session else {
            return false;
        };
        if self.drag.is_some() {
            return true;
        }
        let Some(after) = s.redo.pop() else {
            return false;
        };
        s.undo.push(std::mem::replace(&mut s.lattice.points, after));
        true
    }
}
