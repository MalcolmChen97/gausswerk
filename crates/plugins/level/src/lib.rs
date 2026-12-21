//! Levelling the scene from the floor: one click fits the plane of the
//! floor around it, three or more fit a plane through the clicked points.
//! Every layer turns so the plane lies square to the up axis, the side it
//! was clicked from up.
//! Its Wall mode then sets the heading: it turns the scene about up only, so
//! a clicked wall (one click, two points along it or three on it) faces
//! along a horizontal axis.
//! With nothing clicked, a flat selection is the floor: select a patch of
//! it, then level.

use glam::Vec3;
use gw_core::Edit;
use gw_core::scene_setup::{SceneMove, flat_normal, floor_up, horizontal_axes, nearest_axis};
use gw_plugin_api::egui::{self, Color32, Stroke};
use gw_plugin_api::{
    Answer, CommandAction, EditorContext, Notice, RequestId, Role, Tool, ToolAbout, ToolContext,
    ToolKey, glam, gw_core, icons,
};
use gw_plugin_kit::overlay::{label, to_screen};
use gw_plugin_kit::plane::{FitError, Plane};
use gw_plugin_kit::widgets::AXIS_COLORS;
use gw_plugin_kit::{PlanePicker, SurfacePoint, plane_of};

/// The Level plugin.
pub struct LevelPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    LevelPlugin
}

impl gw_plugin_api::Plugin for LevelPlugin {
    fn id(&self) -> &str {
        "gausswerk.level"
    }

    fn name(&self) -> &str {
        "Level"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(LevelTool::default());
    }
}

const LINE: Color32 = Color32::from_rgb(120, 220, 255);

const NOT_A_WALL: &str = "Not a wall: too near level";

const NOT_FLAT: &str = "The selection isn't flat: click the floor, or select a patch of it";

/// What the selection offers as the floor when no points are clicked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum SelectedFloor {
    #[default]
    Nothing,
    NotFlat,
    /// A flat patch: its center and normal (either side).
    Flat {
        point: Vec3,
        normal: Vec3,
    },
}

impl SelectedFloor {
    fn of(doc: &gw_core::Document) -> Self {
        let Some(stats) = doc.selection_stats() else {
            return Self::Nothing;
        };
        match flat_normal(stats.covariance) {
            Some(normal) => Self::Flat {
                point: stats.mean,
                normal,
            },
            None => Self::NotFlat,
        }
    }
}

/// What the clicked points are on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// The floor: level the scene.
    #[default]
    Floor,
    /// A wall: turn the scene about up only.
    Wall,
}

/// What the clicked points ask for.
struct Plan {
    scene_move: SceneMove,
    /// Where to show it: the plane's point, or the middle of two points.
    at: Vec3,
    /// In Wall mode, which way the wall faces now and the axis it is
    /// turned to.
    wall: Option<(Vec3, Vec3)>,
}

#[derive(Default)]
pub struct LevelTool {
    mode: Mode,
    /// The clicked points.
    points: Vec<SurfacePoint>,
    picker: PlanePicker,
    /// Floor mode: also move the scene so the floor is at height 0.
    floor_at_zero: bool,
    /// Wall mode: the axis the wall's front is turned to face; `None`, or
    /// one that isn't horizontal (the up axis changed), is the nearest.
    toward: Option<Vec3>,
    /// The scene's up, for the options panel (which has no context).
    up: Vec3,
    /// Where the camera is, for which side of a selected floor is up.
    eye: Vec3,
    /// The selection as the floor, and the document revision it is of:
    /// summing the selection takes too long to do every frame.
    selected: Option<(u64, SelectedFloor)>,
}

impl LevelTool {
    fn plan(&self, up: Vec3) -> Result<Plan, &'static str> {
        match self.mode {
            Mode::Floor => {
                let (point, normal, eye) = match self.selected_floor() {
                    SelectedFloor::Flat { point, normal } if self.points.is_empty() => {
                        (point, normal, self.eye)
                    }
                    SelectedFloor::NotFlat if self.points.is_empty() => return Err(NOT_FLAT),
                    _ => {
                        let plane = plane_of(&self.points)?;
                        let n = self.points.len() as f32;
                        let eye = self.points.iter().map(|p| p.eye).sum::<Vec3>() / n;
                        (plane.point, plane.normal, eye)
                    }
                };
                let normal = floor_up(normal, point, eye, up);
                Ok(Plan {
                    scene_move: SceneMove::level(normal, point, up, self.floor_at_zero),
                    at: point,
                    wall: None,
                })
            }
            Mode::Wall => {
                let (at, facing) = wall_facing(&self.points, up)?;
                let target = self
                    .toward
                    .filter(|t| t.dot(up).abs() < 0.5)
                    .or_else(|| nearest_axis(facing, up))
                    .ok_or("No axis square to up")?;
                let scene_move = SceneMove::heading(facing, at, up, target).ok_or(NOT_A_WALL)?;
                Ok(Plan {
                    scene_move,
                    at,
                    wall: Some((facing, target)),
                })
            }
        }
    }

    fn selected_floor(&self) -> SelectedFloor {
        self.selected.map(|(_, floor)| floor).unwrap_or_default()
    }

    /// Whether the floor is the selection rather than clicked points.
    fn levels_selection(&self) -> bool {
        self.mode == Mode::Floor
            && self.points.is_empty()
            && matches!(self.selected_floor(), SelectedFloor::Flat { .. })
    }

    /// Levels the scene (or aligns its heading) from the points, saying
    /// what it did.
    fn turn(&mut self, ctx: &mut EditorContext<'_>) -> Option<String> {
        let up = ctx.camera().up_frame * Vec3::Y;
        let plan = self.plan(up).ok()?;
        let (name, done) = match self.mode {
            Mode::Floor => ("Level Scene", "Levelled the scene"),
            Mode::Wall => ("Align Heading", "Aligned the heading"),
        };
        let scene_move = plan.scene_move;
        ctx.edit(name, Edit::MoveScene { scene_move });
        // Done with them; undo then undoes the move, not a point.
        self.points.clear();
        self.picker.moved();
        Some(format!(
            "{done}: turned by {:.2}°",
            plan.scene_move.angle_degrees()
        ))
    }

    fn draw(&self, ctx: &ToolContext<'_>, up: Vec3) {
        let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, p);
        let shown: Vec<_> = self.points.iter().filter_map(|p| screen(p.point)).collect();
        if shown.len() == self.points.len() && shown.len() >= 2 {
            let mut outline = shown.clone();
            if shown.len() >= 3 {
                outline.push(shown[0]);
            }
            ctx.painter()
                .add(egui::Shape::line(outline, Stroke::new(1.5, LINE)));
        }
        for p in &shown {
            ctx.painter().circle_filled(*p, 4.0, LINE);
        }
        match self.plan(up) {
            Ok(plan) => {
                if let Some((facing, target)) = plan.wall {
                    draw_heading(ctx, plan.at, facing, target, up);
                }
                let angle = plan.scene_move.angle_degrees();
                let text = match self.mode {
                    Mode::Floor => format!("Tilted {angle:.2}°"),
                    Mode::Wall => format!("Off by {angle:.2}°"),
                };
                if let Some(c) = screen(plan.at) {
                    label(ctx.painter(), c + egui::vec2(0.0, -18.0), &text);
                }
            }
            Err(why) => {
                if let Some(last) = shown.last() {
                    label(ctx.painter(), *last + egui::vec2(0.0, -18.0), why);
                }
            }
        }
        self.picker.draw(ctx, LINE);
    }
}

/// Where a wall is and which way its front faces (toward where the camera
/// was at the clicks), from the points clicked on it: one click fits the
/// surface around it, two lie along the wall, three or more fit a plane.
fn wall_facing(points: &[SurfacePoint], up: Vec3) -> Result<(Vec3, Vec3), &'static str> {
    let (at, facing) = match points {
        [] => return Err("Click a wall"),
        [p] => {
            let plane = p.fit.map_err(FitError::message)?.plane;
            let plane = plane.facing(p.eye - plane.point);
            (plane.point, plane.normal)
        }
        [a, b] => {
            let along = b.point - a.point;
            let normal = up.cross(along);
            // At most 60° from level, else the heading is mostly noise.
            if normal.length() <= along.length() * 0.5 {
                return Err("Spread the points along the wall, not up it");
            }
            let at = (a.point + b.point) / 2.0;
            let eye = (a.eye + b.eye) / 2.0;
            (at, Plane::new(at, normal).facing(eye - at).normal)
        }
        _ => {
            let at: Vec<Vec3> = points.iter().map(|p| p.point).collect();
            let plane = Plane::through(&at).ok_or("Spread the points out")?;
            let eye = points.iter().map(|p| p.eye).sum::<Vec3>() / points.len() as f32;
            let plane = plane.facing(eye - plane.point);
            (plane.point, plane.normal)
        }
    };
    // The surface is within 30° of level: a floor or a slope, not a wall.
    if facing.cross(up).length() < 0.5 {
        return Err(NOT_A_WALL);
    }
    Ok((at, facing))
}

/// The wall's heading (solid) and the axis it will face (dashed, in the
/// axis's color), from `at`.
fn draw_heading(ctx: &ToolContext<'_>, at: Vec3, facing: Vec3, target: Vec3, up: Vec3) {
    let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, p);
    let length = 0.15 * ctx.camera().eye.distance(at);
    let flat = (facing - up * facing.dot(up)).normalize_or_zero();
    let (Some(a), Some(f), Some(t)) = (
        screen(at),
        screen(at + flat * length),
        screen(at + target * length),
    ) else {
        return;
    };
    let color = AXIS_COLORS[axis_index(target)];
    ctx.painter().line_segment([a, f], Stroke::new(2.0, LINE));
    ctx.painter().add(egui::Shape::dashed_line(
        &[a, t],
        Stroke::new(2.0, color),
        6.0,
        4.0,
    ));
    label(ctx.painter(), t + egui::vec2(0.0, -14.0), axis_name(target));
}

/// 0, 1 or 2 for an axis along X, Y or Z.
fn axis_index(axis: Vec3) -> usize {
    let a = axis.abs();
    if a.x >= a.y && a.x >= a.z {
        0
    } else if a.y >= a.z {
        1
    } else {
        2
    }
}

/// "+X", "−Z" and so on.
fn axis_name(axis: Vec3) -> &'static str {
    let negative = axis.dot(Vec3::ONE) < 0.0;
    match (axis_index(axis), negative) {
        (0, false) => "+X",
        (0, true) => "−X",
        (1, false) => "+Y",
        (1, true) => "−Y",
        (_, false) => "+Z",
        (_, true) => "−Z",
    }
}

impl Tool for LevelTool {
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            icon: icons::ANGLE,
            role: Role::Transform,
            description: "Turns the scene so the floor is level, or about up so a wall faces along an \
                          axis, from points clicked on them.",
            help: "Turns the scene so that its floor is level: click the floor once, click \
                  three or more points on it, or select a patch of it first. The Wall mode \
                  then turns the scene so that a wall faces along an axis.",
            keywords: &[
                "floor",
                "ground",
                "horizon",
                "straighten",
                "up axis",
                "heading",
                "yaw",
                "wall",
                "north",
                "square up",
            ],
            order: 50,
            ..ToolAbout::new("level", "Level")
        }
    }

    fn instructions(&self) -> Option<String> {
        Some(
            match self.mode {
                Mode::Floor => {
                    "Click: mark the floor (one point, or three or more), or select a patch of it"
                }
                Mode::Wall => "Click: mark the wall (one point, two along it, or three or more)",
            }
            .to_owned(),
        )
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![ToolKey::undo("last point")]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        let up = self.up;
        let before = self.mode;
        egui::ComboBox::from_id_salt("level mode")
            .selected_text(match self.mode {
                Mode::Floor => "Floor",
                Mode::Wall => "Wall",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.mode, Mode::Floor, "Floor")
                    .on_hover_text("Level the scene from points on the floor.");
                ui.selectable_value(&mut self.mode, Mode::Wall, "Wall")
                    .on_hover_text(
                        "Turn the scene about up only, so a wall faces along an axis: level \
                     the floor first",
                    );
            });
        if self.mode != before {
            self.cancel();
        }
        self.picker.radius_ui(ui);
        match self.mode {
            Mode::Floor => {
                ui.checkbox(&mut self.floor_at_zero, "Floor at height 0")
                    .on_hover_text("Also move the scene so the floor is at height 0.");
            }
            Mode::Wall => {
                let toward = self.toward.filter(|t| t.dot(up).abs() < 0.5);
                egui::ComboBox::from_id_salt("level_wall_faces")
                    .selected_text(toward.map_or("Nearest axis", axis_name))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.toward, None, "Nearest axis");
                        for axis in horizontal_axes(up) {
                            ui.selectable_value(&mut self.toward, Some(axis), axis_name(axis));
                        }
                    })
                    .response
                    .on_hover_text(
                        "Which way the wall's front (the side you clicked from) faces \
                         afterwards. Nearest axis turns by 45° at most.",
                    );
            }
        }
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let (label, hint) = match self.mode {
            Mode::Floor => ("Level", "Turn every layer so the floor's plane is level"),
            Mode::Wall => (
                "Align heading",
                "Turn every layer about up so the wall faces along the chosen axis",
            ),
        };
        let plan = self.plan(self.up);
        let from = if self.levels_selection() {
            "The selection: turns"
        } else {
            "Turns"
        };
        let outcome = plan.as_ref().map_or_else(
            |_| String::new(),
            |plan| format!("{from} by {:.2}°", plan.scene_move.angle_degrees()),
        );
        Some(CommandAction {
            hint: hint.into(),
            why_not: plan.err().map(str::to_owned).or_else(|| ctx.why_no_edit()),
            outcome,
            ..CommandAction::new(label)
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        if let Some(done) = self.turn(ctx) {
            ctx.notify(Notice::Done, done);
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        if let Some((point, _)) = self.picker.update(ctx) {
            self.points.push(point);
        }
        self.up = ctx.camera().up_frame * Vec3::Y;
        self.eye = ctx.camera().eye;
        let revision = ctx.document().revision();
        if self.selected.is_none_or(|(r, _)| r != revision) {
            self.selected = Some((revision, SelectedFloor::of(ctx.document())));
        }
        self.draw(ctx, self.up);
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        self.picker.answered(id, &answer);
    }

    fn deactivate(&mut self) {
        self.picker.reset();
    }

    fn cancel(&mut self) -> bool {
        let had = !self.points.is_empty();
        self.points.clear();
        self.picker.reset();
        had
    }

    /// Undo takes back the last point while there are any.
    fn undo(&mut self) -> bool {
        self.points.pop().is_some()
    }
}
