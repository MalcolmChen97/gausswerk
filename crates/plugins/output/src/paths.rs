//! Camera paths (`gw_core::camera_path`): View → New Camera Path starts
//! one at the viewport's camera, listed in the outliner's Paths group (the
//! Layers plugin's). While one is active, its timeline is the object bar at
//! the viewport's bottom: play it, scrub through it, drag its keys in time,
//! and add the viewport's camera as a key. Its Keys section lists the keys
//! for exact times, and every visible path is drawn in the viewport as its
//! eye's line with a camera at each key. The motion itself is `path.rs`'s.

use gw_plugin_api::egui::{self, Pos2, Sense, Stroke, WidgetInfo, WidgetType};
use gw_plugin_api::gw_core::camera_path::{CameraPath, PathKey};
use gw_plugin_api::gw_core::saved_view::ViewPose;
use gw_plugin_api::gw_core::{self, Edit};
use gw_plugin_api::{
    ActiveObject, AppliesTo, CameraMove, EditorContext, Menu, MenuItem, OverlayContext, Panel,
    PanelKind, Section, SectionGroup, ToolContext, icons,
};
use gw_plugin_kit::widgets;

use crate::draw::{Canvas, Look, PATH};
use crate::path;

/// The name a new path gets: "Path" and the number after the highest one
/// so named.
pub fn next_name(paths: &[CameraPath]) -> String {
    let highest = paths
        .iter()
        .filter_map(|p| p.name.strip_prefix("Path ")?.parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    format!("Path {}", highest + 1)
}

/// View → New Camera Path: a path with the viewport's camera as its first
/// key, which becomes the active object.
pub(crate) struct NewPath;

impl MenuItem for NewPath {
    fn name(&self) -> &str {
        "New Camera Path"
    }

    fn menu(&self) -> Menu {
        Menu::View
    }

    fn group(&self) -> &str {
        "saved views"
    }

    fn icon(&self) -> &str {
        icons::PATH
    }

    fn hint(&self) -> Option<&str> {
        Some(
            "Start a camera path at the viewport's camera: add the cameras it goes \
             through as keys on its timeline, then play it.",
        )
    }

    fn keywords(&self) -> &[&str] {
        &[
            "fly-through",
            "flythrough",
            "animation",
            "keyframe",
            "timeline",
            "camera",
            "video",
        ]
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        let paths = ctx.document().paths();
        let index = paths.len();
        let path = CameraPath {
            name: next_name(paths),
            visible: true,
            keys: vec![PathKey {
                time: 0.0,
                pose: ctx.camera().pose(),
            }],
        };
        // Picking a path clears the selection: here in the same undo step.
        let mode = gw_core::SelectionMode::Subtract;
        let edit = Edit::Batch(vec![
            Edit::AddPath { path },
            Edit::Select {
                splats: gw_core::Splats::All,
                mode,
            },
            Edit::SelectFaces {
                faces: gw_core::Faces::All,
                mode,
            },
        ]);
        ctx.edit("New Camera Path", edit);
        ctx.set_active_object(ActiveObject::Path(index));
    }
}

/// The active object, if it's a path the document has.
fn active_path(ctx: &EditorContext<'_>) -> Option<usize> {
    let ActiveObject::Path(k) = ctx.active_object() else {
        return None;
    };
    (k < ctx.document().paths().len()).then_some(k)
}

/// A key's time being changed: its path, its index, and the time so far.
type Moving = Option<(usize, usize, f32)>;

/// The Keys section of the active path, its timeline (the object bar),
/// and the paths' drawing.
#[derive(Default)]
pub(crate) struct PathSection {
    /// The path the playhead is on, and where it is, in seconds.
    playhead: (usize, f32),
    playing: bool,
    /// The bar was drawn since the overlay last ran. The overlay runs every
    /// frame and the bar only while its path is active: when it wasn't
    /// drawn, playing stops.
    bar_shown: bool,
    /// Where playing last put the viewport's camera: a camera elsewhere
    /// was moved by the user, which stops playing.
    went: Option<ViewPose>,
    /// A key dragged on the timeline.
    dragged: Moving,
    /// A key whose time is typed in the section.
    typed: Moving,
    /// The duration being typed: the path, and seconds.
    duration: Option<(usize, f32)>,
    /// The active path, as the handles last saw it (they run only while
    /// one is active): drawn by them, on top, rather than by the overlay.
    active: Option<usize>,
}

impl PathSection {
    /// Path `k` as it shows now: with a key being moved where it's going.
    fn shown(&self, k: usize, saved: &CameraPath) -> CameraPath {
        match self.dragged.or(self.typed) {
            Some((p, i, time)) if p == k && i < saved.keys.len() => path::retime(saved, i, time),
            _ => saved.clone(),
        }
    }

    /// The playhead's time on path `k`: a path just made active starts at
    /// its beginning, stopped.
    fn time(&mut self, k: usize) -> f32 {
        if self.playhead.0 != k {
            self.playhead = (k, 0.0);
            self.playing = false;
        }
        self.playhead.1
    }

    /// Puts the playhead at `time` and the viewport's camera where the path
    /// is then.
    fn go(&mut self, ctx: &mut EditorContext<'_>, k: usize, path: &CameraPath, time: f32) {
        let time = time.clamp(0.0, path.duration());
        self.playhead = (k, time);
        let pose = path::pose_at(path, time);
        self.went = Some(pose);
        ctx.move_camera(CameraMove::Go(pose));
    }

    /// While playing: the playhead on by a frame's time, the camera with it,
    /// until the end, or until the user moves the camera.
    fn tick(&mut self, ui: &egui::Ui, ctx: &mut EditorContext<'_>, k: usize, path: &CameraPath) {
        if !self.playing {
            return;
        }
        if let Some(went) = self.went
            && moved_away(&ctx.camera().pose(), &went)
        {
            self.playing = false;
            return;
        }
        // A long frame (a hitch, a dialog) doesn't skip the path ahead.
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let time = self.playhead.1 + dt;
        if time >= path.duration() {
            self.playing = false;
        }
        self.go(ctx, k, path, time);
        ui.ctx().request_repaint();
    }

    /// The timeline of path `k`: its keys as diamonds along it, and the
    /// playhead. Dragging moves the playhead (and the camera), or a key
    /// that's under the pointer; clicking a key goes to it.
    fn timeline(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let saved = ctx.document().paths()[k].clone();
        let shown = self.shown(k, &saved);
        let width = (ui.available_width() - 40.0).clamp(120.0, 520.0);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 24.0), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, "Timeline"));
        let response = response.on_hover_text(
            "Drag to move through the path; drag a key to change its time, click one to go to it.",
        );
        let track = Track::new(rect, &shown);
        let pointer = response.interact_pointer_pos().or(response.hover_pos());
        let under = pointer.and_then(|p| track.key_under(&shown, p));
        if response.drag_started() {
            self.playing = false;
            self.dragged = under.map(|i| (k, i, shown.keys[i].time));
        }
        if response.dragged()
            && let Some(pos) = pointer
        {
            match self.dragged {
                Some((_, i, _)) => {
                    self.dragged = Some((k, i, track.time(pos.x)));
                    let moved = self.shown(k, &saved);
                    if let Some(key) = moved.keys.get(i) {
                        self.playhead = (k, key.time);
                    }
                }
                None => self.go(ctx, k, &shown, track.time(pos.x)),
            }
        }
        if response.drag_stopped()
            && let Some((_, i, time)) = self.dragged.take()
        {
            let moved = path::retime(&saved, i, time);
            if moved != saved && ctx.can_edit() {
                self.playhead = (k, moved.keys[i].time);
                ctx.edit(
                    "Move Key",
                    Edit::ChangePath {
                        index: k,
                        path: moved,
                    },
                );
            }
        }
        if response.clicked()
            && let Some(pos) = pointer
        {
            self.playing = false;
            let time = under.map_or(track.time(pos.x), |i| shown.keys[i].time);
            self.go(ctx, k, &shown, time);
        }
        let hovered = if response.hovered() { under } else { None };
        track.paint(ui, &shown, self.playhead.1, hovered);
    }

    /// The rows of path `k`'s keys: each one's time, and buttons to go to
    /// it, set it from the viewport and delete it.
    fn key_rows(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let saved = ctx.document().paths()[k].clone();
        let shown = self.shown(k, &saved);
        let mut action = None;
        let mut typing = false;
        egui::Grid::new("path keys")
            .num_columns(5)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                for (i, key) in shown.keys.iter().enumerate() {
                    ui.label(egui::RichText::new(format!("{}", i + 1)).monospace().weak());
                    let mut time = key.time;
                    let field = ui.add(
                        egui::DragValue::new(&mut time)
                            .speed(0.02)
                            .max_decimals(2)
                            .suffix(" s"),
                    );
                    if field.changed() {
                        self.typed = Some((k, i, time));
                    }
                    typing |= field.dragged() || field.has_focus();
                    let go = ui
                        .small_button(icons::SIGN_IN)
                        .on_hover_text("Go to the key.");
                    if go.clicked() {
                        action = Some(KeyAction::Go(i));
                    }
                    let set = ui
                        .small_button(icons::ARROWS_CLOCKWISE)
                        .on_hover_text("Make the key the viewport's camera as it is now.");
                    if set.clicked() {
                        action = Some(KeyAction::Set(i));
                    }
                    let only = (shown.keys.len() < 2).then_some("A path keeps one key at least.");
                    let delete =
                        widgets::add_unless(ui, only, egui::Button::new(icons::TRASH).small())
                            .on_hover_text("Delete the key.");
                    if delete.clicked() {
                        action = Some(KeyAction::Delete(i));
                    }
                    ui.end_row();
                }
            });
        if !typing && let Some((p, i, time)) = self.typed.take() {
            let moved = path::retime(&saved, i, time);
            if p == k && moved != saved {
                ctx.edit(
                    "Change Key Time",
                    Edit::ChangePath {
                        index: k,
                        path: moved,
                    },
                );
            }
        }
        match action {
            Some(KeyAction::Go(i)) => self.go(ctx, k, &saved, saved.keys[i].time),
            Some(KeyAction::Set(i)) => {
                let mut path = saved.clone();
                path.keys[i].pose = ctx.camera().pose();
                ctx.edit("Set Key from Viewport", Edit::ChangePath { index: k, path });
            }
            Some(KeyAction::Delete(i)) => {
                if let Some(path) = path::remove_key(&saved, i) {
                    ctx.edit("Delete Key", Edit::ChangePath { index: k, path });
                }
            }
            None => {}
        }
    }

    /// Path `k`'s duration: changing it slows or speeds up the whole path.
    fn duration_line(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let saved = ctx.document().paths()[k].clone();
        let mut seconds = match self.duration {
            Some((p, s)) if p == k => s,
            _ => saved.duration(),
        };
        let mut active = false;
        widgets::labeled_line(ui, "Duration", |ui| {
            let single = (saved.keys.len() < 2).then_some("Add a key: one key takes no time.");
            let field = widgets::add_unless(
                ui,
                single,
                egui::DragValue::new(&mut seconds)
                    .range(0.1..=3600.0)
                    .speed(0.05)
                    .max_decimals(2)
                    .suffix(" s"),
            )
            .on_hover_text("How long the path takes: its keys' times stretch or shrink alike.");
            if field.changed() {
                self.duration = Some((k, seconds));
            }
            active = field.dragged() || field.has_focus();
        });
        if !active
            && let Some((p, seconds)) = self.duration.take()
            && p == k
            && let Some(path) = path::with_duration(&saved, seconds)
            && path != saved
        {
            ctx.edit("Change Path Duration", Edit::ChangePath { index: k, path });
        }
    }
}

/// What a key's row asked for.
enum KeyAction {
    Go(usize),
    Set(usize),
    Delete(usize),
}

/// Whether the viewport's camera `now` isn't where playing put it, `went`
/// (but for rounding: the camera keeps angles, not the eye).
fn moved_away(now: &ViewPose, went: &ViewPose) -> bool {
    let tolerance = went.distance() * 1e-3;
    now.eye.distance(went.eye) > tolerance
        || now.target.distance(went.target) > tolerance
        || (now.fov_y - went.fov_y).abs() > 1e-3
}

/// Where a timeline's times are on screen.
struct Track {
    rect: egui::Rect,
    /// The line itself, inside `rect` by a diamond's half width.
    line: egui::Rect,
    /// The time at the line's right end: the path's end, or a little more
    /// for a path that takes no time yet.
    end: f32,
}

impl Track {
    fn new(rect: egui::Rect, path: &CameraPath) -> Self {
        Self {
            rect,
            line: rect.shrink2(egui::vec2(8.0, 0.0)),
            end: path.duration().max(path::SPACING),
        }
    }

    fn x(&self, time: f32) -> f32 {
        self.line.left() + self.line.width() * time / self.end
    }

    fn time(&self, x: f32) -> f32 {
        ((x - self.line.left()) / self.line.width() * self.end).clamp(0.0, self.end)
    }

    /// The key whose diamond is under `pos`, the nearest one.
    fn key_under(&self, path: &CameraPath, pos: Pos2) -> Option<usize> {
        let distance = |k: &PathKey| (self.x(k.time) - pos.x).abs();
        let (i, key) = path
            .keys
            .iter()
            .enumerate()
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))?;
        (distance(key) <= 7.0).then_some(i)
    }

    fn paint(&self, ui: &egui::Ui, path: &CameraPath, playhead: f32, hovered: Option<usize>) {
        let painter = ui.painter_at(self.rect.expand(2.0));
        let visuals = ui.visuals();
        let y = self.rect.center().y;
        let weak = visuals.weak_text_color();
        painter.line_segment(
            [
                egui::pos2(self.line.left(), y),
                egui::pos2(self.line.right(), y),
            ],
            Stroke::new(1.0, weak),
        );
        painter.line_segment(
            [
                egui::pos2(self.x(0.0), y),
                egui::pos2(self.x(path.duration()), y),
            ],
            Stroke::new(2.0, PATH.gamma_multiply(0.7)),
        );
        // A tick a second, or every few seconds so they're 12 points apart.
        let step = [1.0, 2.0, 5.0, 10.0, 30.0, 60.0]
            .into_iter()
            .find(|s| self.line.width() * s / self.end >= 12.0)
            .unwrap_or(120.0);
        let mut tick = 0.0;
        while tick <= self.end {
            let x = self.x(tick);
            painter.line_segment(
                [egui::pos2(x, y + 4.0), egui::pos2(x, y + 7.0)],
                Stroke::new(1.0, weak),
            );
            tick += step;
        }
        for (i, key) in path.keys.iter().enumerate() {
            let r = if hovered == Some(i) { 6.5 } else { 5.0 };
            let c = egui::pos2(self.x(key.time), y);
            let points = vec![
                c + egui::vec2(0.0, -r),
                c + egui::vec2(r, 0.0),
                c + egui::vec2(0.0, r),
                c + egui::vec2(-r, 0.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                PATH,
                Stroke::new(1.0, visuals.extreme_bg_color),
            ));
        }
        let x = self.x(playhead);
        painter.line_segment(
            [
                egui::pos2(x, self.rect.top() + 1.0),
                egui::pos2(x, self.rect.bottom() - 1.0),
            ],
            Stroke::new(2.0, visuals.strong_text_color()),
        );
    }
}

impl Panel for PathSection {
    fn title(&self) -> &str {
        "Keys"
    }

    fn icon(&self) -> &str {
        icons::PATH
    }

    fn hint(&self) -> Option<&str> {
        Some("The active camera path's keys: the cameras it goes through, and when.")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "path",
            "keyframe",
            "timeline",
            "duration",
            "camera",
            "fly-through",
        ]
    }

    fn kind(&self) -> PanelKind {
        PanelKind::Section(Section {
            applies_to: AppliesTo::PATHS,
            bar: true,
            ..Section::new(SectionGroup::Placement)
        })
    }

    fn summary(&self, ctx: &EditorContext<'_>) -> Option<String> {
        let path = ctx.document().paths().get(active_path(ctx)?)?;
        Some(format!("{:.1} s", path.duration()))
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_path(ctx) else {
            return;
        };
        self.duration_line(ui, ctx, k);
        ui.add_space(4.0);
        self.key_rows(ui, ctx, k);
    }

    fn object_bar(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_path(ctx) else {
            return;
        };
        self.bar_shown = true;
        let time = self.time(k);
        let path = ctx.document().paths()[k].clone();
        self.tick(ui, ctx, k, &path);
        let (icon, tip) = if self.playing {
            (icons::PAUSE, "Pause")
        } else {
            (icons::PLAY, "Play: the viewport's camera follows the path.")
        };
        let single = (path.keys.len() < 2).then_some("Add a key: a path of one key doesn't move.");
        if widgets::add_unless(ui, single, egui::Button::new(icon).frame(false))
            .on_hover_text(tip)
            .clicked()
        {
            self.playing = !self.playing;
            if self.playing {
                // From the start again, at the end.
                let from = if time >= path.duration() { 0.0 } else { time };
                self.go(ctx, k, &path, from);
            }
        }
        ui.label(
            egui::RichText::new(format!("{:.1} / {:.1} s", self.playhead.1, path.duration()))
                .monospace(),
        );
        self.timeline(ui, ctx, k);
        let add = widgets::add_unless(
            ui,
            (!ctx.can_edit()).then_some("Wait for the running job."),
            egui::Button::new(icons::PLUS).frame(false),
        )
        .on_hover_text(
            "Add Key: the viewport's camera, at the playhead (after the last key, when the \
             playhead is on a key).",
        );
        if add.clicked() {
            let (added, i) = path::add_key(&path, self.playhead.1, ctx.camera().pose());
            self.playing = false;
            self.playhead = (k, added.keys[i].time);
            self.went = None;
            ctx.edit(
                "Add Key",
                Edit::ChangePath {
                    index: k,
                    path: added,
                },
            );
        }
    }

    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        let Some(k) = active_path(ctx) else {
            self.active = None;
            return false;
        };
        self.active = Some(k);
        let path = self.shown(k, &ctx.document().paths()[k]);
        draw_path(&Canvas::of_tool(ctx), &path, true);
        false
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        if !std::mem::take(&mut self.bar_shown) {
            self.playing = false;
        }
        // The handles run after this, while a path is active, and say which
        // one it is again.
        let active = self.active.take();
        let canvas = Canvas::of_overlay(ctx);
        for (k, path) in ctx.document().paths().iter().enumerate() {
            if path.visible && Some(k) != active {
                draw_path(&canvas, &self.shown(k, path), false);
            }
        }
    }
}

/// Draws `path`: its eye's line, and a camera at each key; the active one
/// brighter, named at its first key.
fn draw_path(canvas: &Canvas<'_>, path: &CameraPath, active: bool) {
    let look = |name| Look {
        color: PATH,
        active,
        size: 0.12,
        name,
    };
    canvas.line(&path::eye_line(path), &look(None));
    for (i, key) in path.keys.iter().enumerate() {
        let name = (active && i == 0).then_some(path.name.as_str());
        canvas.camera(&key.pose, &look(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_paths_are_numbered_after_the_highest() {
        let path = |name: &str| CameraPath {
            name: name.into(),
            visible: true,
            keys: Vec::new(),
        };
        assert_eq!(next_name(&[]), "Path 1");
        assert_eq!(next_name(&[path("Path 4"), path("Drone")]), "Path 5");
    }
}
