//! Saved views (`gw_core::saved_view`): View → Save View keeps the
//! viewport's camera as an object of the scene, listed in the outliner's
//! Views group (the Layers plugin's), to go back to and to render from. The
//! active one's Viewpoint section holds its camera for exact input, and its
//! handles in the viewport move and aim it (`handles.rs`). Every visible one
//! is drawn in the viewport as a camera looking where it looks.

use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::gw_core::saved_view::SavedView;
use gw_plugin_api::{
    ActiveObject, Answer, AppliesTo, CameraMove, EditorContext, Menu, MenuAbout, MenuItem,
    OverlayContext, Panel, PanelAbout, PanelKind, RequestId, Role, Section, SectionGroup,
    SectionRow, ToolContext, egui, icons,
};
use gw_plugin_kit::form::{self, Decimals, Draft, Form};

use crate::draw::{Canvas, Look, Playing, VIEW};
use crate::handles::{CameraHandles, Outcome, Part};

/// The name a new view gets: "View" and the number after the highest one
/// so named.
pub fn next_name(views: &[SavedView]) -> String {
    let highest = views
        .iter()
        .filter_map(|v| v.name.strip_prefix("View ")?.parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    format!("View {}", highest + 1)
}

/// View → Save View: keeps the viewport's camera as a view, which becomes
/// the active object.
pub(crate) struct SaveView;

impl MenuItem for SaveView {
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            group: "saved views",
            // On the tools rail, with the paths: views are kept to render from.
            role: Some(Role::Output),
            icon: icons::CAMERA_PLUS,
            description: "Keeps the viewport's camera as a view of the scene, to go back to and \
                          render from.",
            keywords: &["bookmark", "camera", "viewpoint", "shot", "remember"],
            order: 300,
            ..MenuAbout::new("save-view", "Save View", Menu::View)
        }
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        let views = ctx.document().views();
        let index = views.len();
        let view = SavedView {
            name: next_name(views),
            visible: true,
            pose: ctx.camera().pose(),
        };
        // Picking a view clears the selection: here in the same undo step
        // (deselecting nothing changes nothing).
        let edit = Edit::Batch(vec![Edit::AddView { view }, Edit::deselect_all()]);
        ctx.edit("Save View", edit);
        ctx.set_active_object(ActiveObject::View(index));
    }
}

/// The active object, if it's a view the document has.
fn active_view(ctx: &EditorContext<'_>) -> Option<usize> {
    let ActiveObject::View(k) = ctx.active_object() else {
        return None;
    };
    (k < ctx.document().views().len()).then_some(k)
}

/// The Viewpoint section of the active view (its camera), and the views'
/// drawing.
#[derive(Default)]
pub(crate) struct ViewSection {
    /// View `.0` as the user has it while they're at one of its fields.
    held: Option<(usize, SavedView)>,
    /// The active view, as the handles last saw it (they run only while
    /// one is active): drawn by them, on top, rather than by the overlay.
    active: Option<usize>,
    /// Whether a camera path plays: its camera is the viewport's then, a
    /// preview of the shot, which views' cameras stay out of.
    playing: Playing,
    /// The active view's camera's handles.
    handles: CameraHandles,
}

impl ViewSection {
    pub(crate) fn new(playing: Playing) -> Self {
        Self {
            playing,
            ..Self::default()
        }
    }

    /// View `k` as it shows now: dragged by a handle or edited, else as
    /// saved.
    fn shown(&self, k: usize, saved: &SavedView) -> SavedView {
        if let Some((_, pose)) = self.handles.dragged(k) {
            return SavedView {
                pose,
                ..saved.clone()
            };
        }
        match &self.held {
            Some((e, view)) if *e == k => view.clone(),
            _ => saved.clone(),
        }
    }

    /// Writes view `k`'s camera, which a change to is an edit of, a number's as
    /// it's let go. Returns the view as the user holds it.
    fn lines(&self, form: &mut Form, ctx: &mut EditorContext<'_>, k: usize) -> Option<SavedView> {
        let mut view = ctx.document().views()[k].clone();
        if let Some((_, pose)) = self.handles.dragged(k) {
            view.pose = pose;
        }
        let draft = form.draft(&view, |form, SavedView { pose, .. }| {
            let projections = [
                (
                    false,
                    "Perspective",
                    "Farther things look smaller, as to the eye.",
                ),
                (
                    true,
                    "Orthographic",
                    "Sizes don't change with depth, as in a plan.",
                ),
            ];
            form.choice("Projection", &mut pose.orthographic, projections);
            let mut degrees = pose.fov_y.to_degrees();
            let field_of_view = form
                .number("Field of view", &mut degrees)
                .limits(5.0..=150.0)
                .speed(0.25)
                .decimals(Decimals::AtMost(1))
                .unit("°")
                .hint(
                    "How much the camera takes in from top to bottom: a smaller angle zooms in. \
                     An orthographic view shows as much as a perspective one does where it looks.",
                );
            if field_of_view.changed() {
                pose.fov_y = degrees.to_radians();
            }
            // No defaults: a camera is where it was put.
            form.xyz("Position", &mut pose.eye).headed();
            form.xyz("Looks at", &mut pose.target);
        });
        match draft {
            Draft::Held(view) => return Some(view),
            // A camera on its target isn't one: the fields go back.
            Draft::Made(view) if view.is_valid() => {
                ctx.edit("Edit View", Edit::ChangeView { index: k, view });
            }
            Draft::Made(_) | Draft::Same => {}
        }
        None
    }
}

impl Panel for ViewSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(Section {
                applies_to: AppliesTo::VIEWS,
                ..Section::new(SectionGroup::Placement)
            }),
            icon: icons::VIDEO_CAMERA,
            description: "The active view's camera: where it is, what it looks at and how much it takes in.",
            keywords: &[
                "view",
                "camera",
                "field of view",
                "fov",
                "orthographic",
                "perspective",
            ],
            order: 0,
            ..PanelAbout::new("viewpoint", "Viewpoint")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        let pose = active_view(ctx).and_then(|i| ctx.document().views().get(i));
        SectionRow {
            summary: pose.map(|view| {
                if view.pose.orthographic {
                    "Orthographic".into()
                } else {
                    format!("{:.0}°", view.pose.fov_y.to_degrees())
                }
            }),
            ..SectionRow::default()
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_view(ctx) else {
            return;
        };
        let mut held = None;
        form::show(ui, |form| {
            form.scope(k, |form| {
                form.row(|form| camera_buttons(form, ctx, k));
                held = self.lines(form, ctx, k);
            });
        });
        self.held = held.map(|view| (k, view));
    }

    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        let Some(k) = active_view(ctx) else {
            self.active = None;
            self.handles.reset();
            return false;
        };
        self.active = Some(k);
        let view = self.shown(k, &ctx.document().views()[k]);
        draw_view(&Canvas::of_tool(ctx), &view, true);
        // A dot at its eye moves it, the ring where it looks aims it.
        let (hot, outcome) = self.handles.run(ctx, k, &[view.pose], |_| true, VIEW);
        if let Some(Outcome::Moved { pose, part, .. }) = outcome {
            let saved = ctx.document().views()[k].clone();
            if saved.pose != pose {
                let name = match part {
                    Part::Eye => "Move View",
                    Part::Target => "Aim View",
                };
                let view = SavedView { pose, ..saved };
                ctx.edit(name, Edit::ChangeView { index: k, view });
            }
        }
        hot
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        self.handles.answered(id, &answer);
    }

    fn pick(&mut self, ctx: &OverlayContext<'_>, pos: egui::Pos2) -> Option<(ActiveObject, f32)> {
        if self.playing.get() {
            return None;
        }
        let canvas = Canvas::of_overlay(ctx);
        let views = ctx.document().views().iter().enumerate();
        views
            .filter(|(_, view)| view.visible)
            .filter_map(|(k, view)| {
                let distance = canvas.camera_distance(&view.pose, VIEW_SIZE, pos)?;
                Some((ActiveObject::View(k), distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        // The handles run after this, while a view is active, and say which
        // one it is again.
        let active = self.active.take();
        if self.playing.get() {
            return;
        }
        let canvas = Canvas::of_overlay(ctx);
        for (k, view) in ctx.document().views().iter().enumerate() {
            if view.visible && Some(k) != active {
                draw_view(&canvas, &self.shown(k, view), false);
            }
        }
    }
}

/// Writes buttons that put the viewport's camera at view `k`'s, and the other way
/// round.
fn camera_buttons(form: &mut Form, ctx: &mut EditorContext<'_>, k: usize) {
    let view = ctx.document().views()[k].clone();
    let go = form
        .button(format!("{}  Go to", icons::SIGN_IN))
        .hint("Look from the view's camera.");
    if go.clicked() {
        ctx.move_camera(CameraMove::Go(view.pose));
    }
    let here = ctx.camera().pose();
    let differs = here != view.pose;
    let set = form
        .button("Set from viewport")
        .enabled(differs)
        .hint(match differs {
            true => "Make the view the viewport's camera as it is now.",
            false => "The view is the viewport's camera already.",
        });
    if set.clicked() {
        let view = SavedView { pose: here, ..view };
        ctx.edit(
            "Set View from Viewport",
            Edit::ChangeView { index: k, view },
        );
    }
}

/// How far a saved view's camera's frame is drawn from its eye, as a share
/// of the distance to what it looks at.
const VIEW_SIZE: f32 = 0.2;

/// Draws `view` as a camera, the active one brighter and named.
fn draw_view(canvas: &Canvas<'_>, view: &SavedView, active: bool) {
    let look = Look {
        color: VIEW,
        active,
        size: VIEW_SIZE,
        name: active.then_some(view.name.as_str()),
    };
    canvas.camera(&view.pose, &look);
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::glam::Vec3;
    use gw_plugin_api::gw_core::saved_view::ViewPose;

    use super::*;

    fn view(name: &str) -> SavedView {
        SavedView {
            name: name.into(),
            visible: true,
            pose: ViewPose {
                eye: Vec3::new(0.0, 0.0, 5.0),
                target: Vec3::ZERO,
                fov_y: 1.0,
                orthographic: false,
            },
        }
    }

    #[test]
    fn new_views_are_numbered_after_the_highest() {
        assert_eq!(next_name(&[]), "View 1");
        let views = [view("View 2"), view("Porch"), view("View 7a")];
        assert_eq!(next_name(&views), "View 3");
    }
}
