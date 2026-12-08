//! Saved views (`gw_core::saved_view`): View → Save View keeps the
//! viewport's camera as an object of the scene, listed in the outliner's
//! Views group (the Layers plugin's), to go back to and to render from. The
//! active one's Viewpoint section holds its camera for exact input, and its
//! handles in the viewport move and aim it (`handles.rs`). Every visible one
//! is drawn in the viewport as a camera looking where it looks.

use gw_plugin_api::egui;
use gw_plugin_api::gw_core::saved_view::SavedView;
use gw_plugin_api::gw_core::{self, Edit};
use gw_plugin_api::{
    ActiveObject, Answer, AppliesTo, CameraMove, EditorContext, Menu, MenuItem, OverlayContext,
    Panel, PanelKind, RequestId, Role, Section, SectionGroup, ToolContext, icons,
};
use gw_plugin_kit::widgets;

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
    fn name(&self) -> &str {
        "Save View"
    }

    fn menu(&self) -> Menu {
        Menu::View
    }

    fn group(&self) -> &str {
        "saved views"
    }

    fn icon(&self) -> &str {
        icons::CAMERA_PLUS
    }

    /// On the tools rail, with the paths: views are kept to render from.
    fn role(&self) -> Option<Role> {
        Some(Role::Output)
    }

    fn hint(&self) -> Option<&str> {
        Some("Keep the viewport's camera as a view of the scene, to go back to and render from.")
    }

    fn keywords(&self) -> &[&str] {
        &["bookmark", "camera", "viewpoint", "shot", "remember"]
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
        let mode = gw_core::SelectionMode::Subtract;
        let edit = Edit::Batch(vec![
            Edit::AddView { view },
            Edit::Select {
                splats: gw_core::Splats::All,
                mode,
            },
            Edit::SelectFaces {
                faces: gw_core::Faces::All,
                mode,
            },
        ]);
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
    /// The fields being edited on view `.0`, shown until they're let go.
    editing: Option<(usize, SavedView)>,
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
    pub fn new(playing: Playing) -> Self {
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
        match &self.editing {
            Some((e, view)) if *e == k => view.clone(),
            _ => saved.clone(),
        }
    }

    /// The fields of view `k`; a change is one edit once let go.
    fn fields(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let saved = ctx.document().views()[k].clone();
        let mut shown = self.shown(k, &saved);
        let (mut changed, mut active) = (false, false);
        let pose = &mut shown.pose;
        widgets::labeled_line(ui, "Projection", |ui| {
            let name = |orthographic| {
                if orthographic {
                    "Orthographic"
                } else {
                    "Perspective"
                }
            };
            egui::ComboBox::from_id_salt("view projection")
                .selected_text(name(pose.orthographic))
                .show_ui(ui, |ui| {
                    for (orthographic, tip) in [
                        (false, "Farther things look smaller, as to the eye."),
                        (true, "Sizes don't change with depth, as in a plan."),
                    ] {
                        let r = ui
                            .selectable_value(
                                &mut pose.orthographic,
                                orthographic,
                                name(orthographic),
                            )
                            .on_hover_text(tip);
                        changed |= r.changed();
                    }
                });
        });
        widgets::labeled_line(ui, "Field of view", |ui| {
            let mut degrees = pose.fov_y.to_degrees();
            let r = ui
                .add(
                    egui::DragValue::new(&mut degrees)
                        .range(5.0..=150.0)
                        .speed(0.25)
                        .max_decimals(1)
                        .suffix("°"),
                )
                .on_hover_text(
                    "How much the camera takes in from top to bottom: a smaller angle zooms in. \
                     An orthographic view shows as much as a perspective one does where it looks.",
                );
            if r.changed() {
                pose.fov_y = degrees.to_radians();
            }
            changed |= r.changed();
            active |= r.dragged() || r.has_focus();
        });
        // No defaults: a camera is where it was put.
        widgets::xyz_header(ui, false);
        for (name, point) in [("Position", &mut pose.eye), ("Looks at", &mut pose.target)] {
            let edit = widgets::xyz_line(ui, name, (point, None), 0.01, "");
            changed |= edit.changed;
            active |= edit.editing;
        }
        if changed {
            self.editing = Some((k, shown.clone()));
        }
        if self.editing.as_ref().is_some_and(|(e, _)| *e == k) && !active {
            let (_, edited) = self.editing.take().expect("editing");
            // A camera on its target isn't one: the fields go back.
            if edited != saved && edited.is_valid() {
                let edit = Edit::ChangeView {
                    index: k,
                    view: edited,
                };
                ctx.edit("Edit View", edit);
            }
        }
    }
}

impl Panel for ViewSection {
    fn title(&self) -> &str {
        "Viewpoint"
    }

    fn icon(&self) -> &str {
        icons::VIDEO_CAMERA
    }

    fn hint(&self) -> Option<&str> {
        Some("The active view's camera: where it is, what it looks at and how much it takes in.")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "view",
            "camera",
            "field of view",
            "fov",
            "orthographic",
            "perspective",
        ]
    }

    fn kind(&self) -> PanelKind {
        PanelKind::Section(Section {
            applies_to: AppliesTo::VIEWS,
            ..Section::new(SectionGroup::Placement)
        })
    }

    fn summary(&self, ctx: &EditorContext<'_>) -> Option<String> {
        let pose = ctx.document().views().get(active_view(ctx)?)?.pose;
        Some(if pose.orthographic {
            "Orthographic".into()
        } else {
            format!("{:.0}°", pose.fov_y.to_degrees())
        })
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_view(ctx) else {
            return;
        };
        ui.horizontal(|ui| {
            let pose = ctx.document().views()[k].pose;
            if ui
                .button(format!("{}  Go to", icons::SIGN_IN))
                .on_hover_text("Look from the view's camera.")
                .clicked()
            {
                ctx.move_camera(CameraMove::Go(pose));
            }
            let here = ctx.camera().pose();
            let set = widgets::add_unless(
                ui,
                (here == pose).then_some("The view is the viewport's camera already."),
                egui::Button::new("Set from viewport"),
            )
            .on_hover_text("Make the view the viewport's camera as it is now.");
            if set.clicked() {
                let view = SavedView {
                    pose: here,
                    ..ctx.document().views()[k].clone()
                };
                ctx.edit(
                    "Set View from Viewport",
                    Edit::ChangeView { index: k, view },
                );
            }
        });
        ui.add_space(4.0);
        self.fields(ui, ctx, k);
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
    use super::*;
    use gw_plugin_api::glam::Vec3;
    use gw_plugin_api::gw_core::saved_view::ViewPose;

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
