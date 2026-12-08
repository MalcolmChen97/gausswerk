//! Saved views (`gw_core::saved_view`): View → Save View keeps the
//! viewport's camera as an object of the scene, listed in the outliner's
//! Views group (the Layers plugin's), to go back to and to render from. The
//! active one's Viewpoint section holds its camera for exact input, and every
//! visible one is drawn in the viewport as a camera looking where it looks.

use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::glam::{Mat4, Vec3};
use gw_plugin_api::gw_core::saved_view::{SavedView, ViewPose};
use gw_plugin_api::gw_core::{self, Edit};
use gw_plugin_api::{
    ActiveObject, AppliesTo, CameraMove, EditorContext, Menu, MenuItem, OverlayContext, Panel,
    PanelKind, Section, SectionGroup, ToolContext, ViewInfo, icons,
};
use gw_plugin_kit::overlay::{label, to_screen};
use gw_plugin_kit::widgets;

/// The color views are drawn in.
const VIEW: Color32 = Color32::from_rgb(255, 196, 92);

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
}

impl ViewSection {
    /// View `k` as it shows now: edited, else as saved.
    fn shown(&self, k: usize, saved: &SavedView) -> SavedView {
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
            return false;
        };
        self.active = Some(k);
        let up = ctx.camera().up_frame * Vec3::Y;
        let canvas = Canvas {
            painter: ctx.painter(),
            view: ctx.view(),
            rect: ctx.response().rect,
            eye: ctx.camera().eye,
            up,
        };
        canvas.view(&self.shown(k, &ctx.document().views()[k]), true);
        false
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        // The handles run after this, while a view is active, and say which
        // one it is again.
        let active = self.active.take();
        let camera = ctx.camera();
        let canvas = Canvas {
            painter: ctx.painter(),
            view: ctx.view(),
            rect: ctx.rect(),
            eye: camera.eye,
            up: camera.up_frame * Vec3::Y,
        };
        for (k, view) in ctx.document().views().iter().enumerate() {
            if view.visible && Some(k) != active {
                canvas.view(&self.shown(k, view), false);
            }
        }
    }
}

/// Where views are drawn: the viewport's painter and camera, and the
/// scene's up direction.
struct Canvas<'a> {
    painter: &'a egui::Painter,
    view: ViewInfo,
    rect: egui::Rect,
    /// The viewport camera's eye: a view seen from there isn't drawn, as
    /// it would only outline the viewport.
    eye: Vec3,
    up: Vec3,
}

impl Canvas<'_> {
    /// Draws `view` as a camera: a pyramid from its eye (a box, for an
    /// orthographic one) to a frame of the viewport's shape, with a
    /// triangle over the frame's top; the active one brighter, named.
    fn view(&self, view: &SavedView, active: bool) {
        let pose = &view.pose;
        if pose.eye.distance(self.eye) < pose.distance() * 1e-3 || !pose.is_valid() {
            return;
        }
        let aspect = self.rect.aspect_ratio();
        let glyph = camera_glyph(pose, self.up, aspect);
        let color = if active {
            VIEW
        } else {
            VIEW.gamma_multiply(0.6)
        };
        let stroke = Stroke::new(if active { 2.0 } else { 1.25 }, color);
        let screen = |p: Vec3| to_screen(&self.view, self.rect, p);
        for [a, b] in glyph.edges() {
            if let (Some(a), Some(b)) = (screen(a), screen(b)) {
                self.painter.line_segment([a, b], stroke);
            }
        }
        let top: Option<Vec<Pos2>> = glyph.top.iter().map(|p| screen(*p)).collect();
        if let Some(top) = top {
            self.painter
                .add(egui::Shape::convex_polygon(top, color, Stroke::NONE));
        }
        if active && let Some(at) = screen(pose.eye) {
            label(self.painter, at + egui::vec2(0.0, 16.0), &view.name);
        }
    }
}

/// A camera's outline in world space.
struct Glyph {
    /// The frame's corners near the eye (all the eye, in perspective) and
    /// away from it, each top left, top right, bottom right, bottom left.
    near: [Vec3; 4],
    far: [Vec3; 4],
    /// A triangle over the far frame's top edge, showing which way is up.
    top: [Vec3; 3],
}

impl Glyph {
    fn edges(&self) -> Vec<[Vec3; 2]> {
        let mut edges = Vec::with_capacity(12);
        for k in 0..4 {
            let next = (k + 1) % 4;
            edges.push([self.far[k], self.far[next]]);
            edges.push([self.near[k], self.far[k]]);
            if self.near[k] != self.near[next] {
                edges.push([self.near[k], self.near[next]]);
            }
        }
        edges
    }
}

/// The outline of the camera `pose` (with `up` up, a frame `aspect` times
/// as wide as high): a fifth of the way to its target, so it's drawn at the
/// scale of what it looks at.
fn camera_glyph(pose: &ViewPose, up: Vec3, aspect: f32) -> Glyph {
    let to_world: Mat4 = pose.view_matrix(up).inverse();
    let right = to_world.x_axis.truncate();
    let up = to_world.y_axis.truncate();
    let forward = -to_world.z_axis.truncate();
    let depth = pose.distance() * 0.2;
    let half_height = depth * (pose.fov_y * 0.5).tan();
    let half_width = half_height * aspect;
    let frame = |center: Vec3| {
        [
            center - right * half_width + up * half_height,
            center + right * half_width + up * half_height,
            center + right * half_width - up * half_height,
            center - right * half_width - up * half_height,
        ]
    };
    let far = frame(pose.eye + forward * depth);
    let near = if pose.orthographic {
        frame(pose.eye)
    } else {
        [pose.eye; 4]
    };
    let lift = half_height * 0.25;
    let mid = (far[0] + far[1]) * 0.5;
    let top = [
        mid - right * half_width * 0.3 + up * lift,
        mid + up * (lift + half_height * 0.35),
        mid + right * half_width * 0.3 + up * lift,
    ];
    Glyph { near, far, top }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn the_glyph_points_where_the_camera_looks_with_its_top_up() {
        let glyph = camera_glyph(&view("v").pose, Vec3::Y, 2.0);
        // A fifth of the way to the target, twice as wide as high.
        for p in glyph.far {
            assert!((p.z - 4.0).abs() < 1e-5, "{p}");
        }
        let width = glyph.far[0].distance(glyph.far[1]);
        let height = glyph.far[1].distance(glyph.far[2]);
        assert!((width - 2.0 * height).abs() < 1e-4);
        assert!(glyph.top[1].y > glyph.far[0].y);
        assert_eq!(glyph.edges().len(), 8, "a pyramid: no near frame");
        let ortho = ViewPose {
            orthographic: true,
            ..view("v").pose
        };
        assert_eq!(camera_glyph(&ortho, Vec3::Y, 2.0).edges().len(), 12);
    }
}
