//! Camera paths (`gw_core::camera_path`): View → New Camera Path starts
//! one at the viewport's camera, listed in the outliner's Paths group (the
//! Layers plugin's). While one is active, its timeline is the object bar at
//! the viewport's bottom: its length, a ruler that moves the playhead (and
//! the camera with it while Follow is on: moving the camera turns it off,
//! so a shot framed for a key stays while the playhead moves), its keys
//! below the ruler to drag in time (each drawn in the shape of its
//! motion, which right-clicking it changes; the wheel zooms in on part of
//! the path, which a strip under the keys shows), and a button that keys the
//! viewport's camera at the playhead. Its Keys section lists the keys for
//! exact times and makes a saved view a key. In the viewport, the active
//! path's keys' cameras have handles: a dot at each eye, and a ring where
//! the key at the playhead looks. Every visible path is drawn in
//! the viewport as its eye's line with a camera at each key, but while one
//! plays: the viewport is its camera then, a preview of the shot. The
//! motion itself is `path.rs`'s.

use gw_plugin_api::egui::{self, CursorIcon, Pos2, Sense, Stroke, WidgetInfo, WidgetType};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::camera_path::{CameraPath, KeyMotion, PathKey};
use gw_plugin_api::gw_core::saved_view::ViewPose;
use gw_plugin_api::gw_core::{self, Edit};
use gw_plugin_api::{
    ActiveObject, AppliesTo, CameraMove, EditorContext, Menu, MenuItem, OverlayContext, Panel,
    PanelKind, Section, SectionGroup, ToolContext, icons,
};
use gw_plugin_kit::overlay::pointer_ray;
use gw_plugin_kit::widgets;

use crate::draw::{Canvas, Look, PATH, Playing};
use crate::path;

/// How long a new path is, in seconds.
const NEW_DURATION: f32 = 10.0;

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
            "Start a camera path at the viewport's camera: move the playhead on its \
             timeline, frame the next view, and add it as a key.",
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
            duration: NEW_DURATION,
            keys: vec![PathKey::new(0.0, ctx.camera().pose())],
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

/// Where a duration is being typed or dragged: each field lets go of its
/// own only.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Bar,
    Section,
}

/// The Keys section of the active path, its timeline (the object bar),
/// and the paths' drawing.
pub(crate) struct PathSection {
    /// The path the playhead is on, and where it is, in seconds.
    playhead: (usize, f32),
    /// Shared with the views' section, which hides its cameras meanwhile.
    playing: Playing,
    /// The bar was drawn since the overlay last ran. The overlay runs every
    /// frame and the bar only while its path is active: when it wasn't
    /// drawn, playing stops.
    bar_shown: bool,
    /// Where the timeline last put the viewport's camera. While the camera
    /// is still there, it follows the playhead; once the user has moved it
    /// (to frame a shot for a key), the playhead moves alone, and playing
    /// stops.
    went: Option<ViewPose>,
    /// A key dragged on the timeline.
    dragged: Moving,
    /// A key whose time is typed in the section.
    typed: Moving,
    /// The key the timeline's context menu is for.
    menu_key: Option<usize>,
    /// Playing starts again from the beginning at the end.
    looping: bool,
    /// A key's camera dragged by its handle in the viewport.
    handle: Option<HandleDrag>,
    /// The part of a path's time the timeline shows, zoomed in: the path,
    /// and the times at its left and right. `None`: all of it.
    zoom: Option<(usize, [f32; 2])>,
    /// A duration being changed: the path, the field, and seconds.
    duration: Option<(usize, Field, f32)>,
    /// The active path, as the handles last saw it (they run only while
    /// one is active): drawn by them, on top, rather than by the overlay.
    active: Option<usize>,
}

impl PathSection {
    pub fn new(playing: Playing) -> Self {
        Self {
            playhead: (0, 0.0),
            playing,
            bar_shown: false,
            went: None,
            dragged: None,
            typed: None,
            menu_key: None,
            looping: false,
            zoom: None,
            handle: None,
            duration: None,
            active: None,
        }
    }

    /// Path `k` as it shows now: with the duration being changed, and a key
    /// being moved where it's going.
    fn shown(&self, k: usize, saved: &CameraPath) -> CameraPath {
        let path = match self.duration {
            Some((p, _, seconds)) if p == k => path::with_duration(saved, seconds),
            _ => saved.clone(),
        };
        let mut path = match self.dragged.or(self.typed) {
            Some((p, i, time)) if p == k => path::retime(&path, i, time),
            _ => path,
        };
        if let Some(drag) = self.handle.filter(|d| d.path == k)
            && let Some(key) = path.keys.get_mut(drag.key)
        {
            key.pose = drag.now;
        }
        path
    }

    /// The playhead's time on path `k`: a path just made active starts at
    /// its beginning, stopped.
    fn time(&mut self, k: usize) -> f32 {
        if self.playhead.0 != k {
            self.playhead = (k, 0.0);
            self.playing.set(false);
            // The camera isn't the path's until the timeline puts it there.
            self.went = None;
        }
        self.playhead.1
    }

    /// Puts the playhead at `time` and the viewport's camera where the path
    /// is then.
    fn go(&mut self, ctx: &mut EditorContext<'_>, k: usize, path: &CameraPath, time: f32) {
        let time = time.clamp(0.0, path.duration);
        self.playhead = (k, time);
        let pose = path::pose_at(path, time);
        self.went = Some(pose);
        ctx.move_camera(CameraMove::Go(pose));
    }

    /// Whether the viewport's camera follows the playhead: it's where the
    /// timeline last put it.
    fn following(&self, ctx: &EditorContext<'_>) -> bool {
        self.went
            .is_some_and(|went| !moved_away(&ctx.camera().pose(), &went))
    }

    /// Moves the playhead to `time`, and the camera with it if it follows.
    fn scrub(&mut self, ctx: &mut EditorContext<'_>, k: usize, path: &CameraPath, time: f32) {
        if self.following(ctx) {
            self.go(ctx, k, path, time);
        } else {
            self.playhead = (k, time.clamp(0.0, path.duration));
        }
    }

    /// Follow: shows whether the camera follows the playhead, and switches
    /// it. Turned on, it takes the camera to the path at the playhead.
    fn follow_button(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        k: usize,
        path: &CameraPath,
    ) {
        let following = self.following(ctx);
        let tip = if following {
            "The camera follows the playhead. Turn it off, or move the camera, \
             and the playhead moves alone, so a shot framed for a key stays."
        } else {
            "The playhead moves alone: the camera stays as it is, for a key. \
             Turn it on to put the camera on the path, following the playhead."
        };
        let text = format!("{} Follow", icons::VIDEO_CAMERA);
        if ui
            .selectable_label(following, text)
            .on_hover_text(tip)
            .clicked()
        {
            self.playing.set(false);
            if following {
                self.went = None;
            } else {
                self.go(ctx, k, path, self.playhead.1);
            }
        }
    }

    /// While playing: the playhead on by a frame's time, the camera with it,
    /// until the end, or until the user moves the camera.
    fn tick(&mut self, ui: &egui::Ui, ctx: &mut EditorContext<'_>, k: usize, path: &CameraPath) {
        if !self.playing.get() {
            return;
        }
        if let Some(went) = self.went
            && moved_away(&ctx.camera().pose(), &went)
        {
            self.playing.set(false);
            return;
        }
        // A long frame (a hitch, a dialog) doesn't skip the path ahead.
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let mut time = self.playhead.1 + dt;
        if time >= path.duration {
            if self.looping {
                time = 0.0;
            } else {
                self.playing.set(false);
            }
        }
        self.go(ctx, k, path, time);
        ui.ctx().request_repaint();
    }

    /// Path `k`'s duration in a field: changed when let go (`field`'s own
    /// change), keeping the keys, or squeezing them in when it ends before
    /// the last.
    fn duration_field(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        k: usize,
        field: Field,
    ) {
        let saved = ctx.document().paths()[k].clone();
        let mut seconds = match self.duration {
            Some((p, f, s)) if p == k && f == field => s,
            _ => self.shown(k, &saved).duration,
        };
        let response = ui
            .add(
                egui::DragValue::new(&mut seconds)
                    .range(0.1..=3600.0)
                    .speed(0.05)
                    .max_decimals(2)
                    .suffix(" s"),
            )
            .on_hover_text(
                "How long the path is. Keys stay where they are; a length that ends \
                 before the last key squeezes them in.",
            );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::DragValue, true, "Duration"));
        if response.changed() {
            self.duration = Some((k, field, seconds));
        }
        let active = response.dragged() || response.has_focus();
        if !active
            && let Some((p, f, seconds)) = self.duration
            && f == field
        {
            self.duration = None;
            let path = path::with_duration(&saved, seconds);
            if p == k && path != saved && path.is_valid() {
                ctx.edit("Change Path Duration", Edit::ChangePath { index: k, path });
            }
        }
    }

    /// The timeline of path `k`: a ruler on top, where pressing or dragging
    /// moves the playhead (snapping to keys near it), and the keys as
    /// diamonds below it, to drag in time or click to go to.
    fn timeline(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize, width: f32) {
        let saved = ctx.document().paths()[k].clone();
        let shown = self.shown(k, &saved);
        let size = egui::vec2(width, Track::RULER + Track::LANE + Track::STRIP);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, "Timeline"));
        let range = self.zoom_range(ui, &response, k, shown.duration);
        let track = Track::new(rect, shown.duration, range);
        let hovered_key = response
            .hover_pos()
            .and_then(|p| track.key_under(&shown, p));
        if response.hovered() && self.dragged.is_none() {
            ui.ctx().set_cursor_icon(if hovered_key.is_some() {
                CursorIcon::Grab
            } else {
                CursorIcon::Default
            });
        }
        let response = response.on_hover_text(if hovered_key.is_some() {
            "Drag the key to change its time; click it to put the playhead there; \
             right-click it for how the camera moves through it. The wheel zooms."
        } else {
            "Click or drag to move the playhead (and the camera, while it follows). \
             The wheel zooms."
        });
        if response.drag_started() {
            self.playing.set(false);
            // Where the press was: the drag starts a few points on.
            let press = ui.input(|i| i.pointer.press_origin());
            self.dragged = press
                .and_then(|p| track.key_under(&shown, p))
                .map(|i| (k, i, shown.keys[i].time));
        }
        if response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
        {
            match self.dragged {
                Some((_, i, _)) => {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    self.dragged = Some((k, i, track.time(pos.x)));
                    if let Some(key) = self.shown(k, &saved).keys.get(i) {
                        self.playhead = (k, key.time);
                    }
                }
                None => self.scrub(ctx, k, &shown, track.snapped(&shown, pos.x)),
            }
        }
        if response.drag_stopped()
            && let Some((_, i, time)) = self.dragged.take()
        {
            let moved = path::retime(&saved, i, time);
            if moved != saved && ctx.can_edit() {
                if let Some(key) = moved.keys.get(i) {
                    self.playhead = (k, key.time);
                }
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
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.playing.set(false);
            let time = match track.key_under(&shown, pos) {
                Some(i) => shown.keys[i].time,
                None => track.snapped(&shown, pos.x),
            };
            self.scrub(ctx, k, &shown, time);
        }
        if response.secondary_clicked() {
            self.menu_key = response
                .interact_pointer_pos()
                .and_then(|p| track.key_under(&shown, p));
        }
        let mut action = None;
        if let Some(i) = self.menu_key
            && let Some(key) = shown.keys.get(i)
        {
            response.context_menu(|ui| {
                if let Some(motion) = motion_menu(ui, key.motion) {
                    action = Some(KeyAction::Motion(i, motion));
                }
                ui.separator();
                let only = (shown.keys.len() < 2).then_some("A path keeps one key at least.");
                let delete = egui::Button::new(format!("{} Delete key", icons::TRASH));
                if widgets::add_unless(ui, only, delete).clicked() {
                    action = Some(KeyAction::Delete(i));
                }
                if action.is_some() {
                    ui.close();
                }
            });
        }
        if let Some(action) = action {
            self.act(ctx, k, &saved, action);
        }
        let hovered = if self.dragged.is_some() {
            self.dragged.map(|(_, i, _)| i)
        } else {
            hovered_key
        };
        track.paint(ui, &shown, self.playhead.1, hovered);
    }

    /// The part of path `k`'s time (`duration` long) the timeline shows:
    /// zoomed in or out by the wheel over it (`response`'s) or a pinch, around
    /// the pointer, and scrolled by a sideways scroll (Shift and the wheel)
    /// or by dragging the strip under the keys, which shows the part shown.
    /// While playing, it scrolls on to keep the playhead in sight.
    fn zoom_range(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        k: usize,
        duration: f32,
    ) -> [f32; 2] {
        let mut range = match self.zoom {
            Some((p, range)) if p == k => zoomed(range, 0.0, 1.0, 0.0, duration),
            _ => [0.0, duration],
        };
        let whole = Track::new(response.rect, duration, [0.0, duration]);
        let width = (whole.right - whole.left).max(1.0);
        if response.hovered()
            && let Some(pos) = response.hover_pos()
        {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
            let factor = (-scroll.y * 0.003).exp() / pinch;
            let span = range[1] - range[0];
            let at = range[0] + (pos.x - whole.left) / width * span;
            let shift = -scroll.x / width * span;
            if factor != 1.0 || shift != 0.0 {
                range = zoomed(range, at, factor, shift, duration);
            }
        }
        // The strip: dragged, it scrolls the part shown as far as the
        // pointer goes over the whole; double-clicked, it shows all.
        let strip = whole.strip;
        let bar = ui.interact(strip, response.id.with("strip"), Sense::click_and_drag());
        let zoomed_in = range != [0.0, duration];
        if zoomed_in {
            let bar = bar.on_hover_text(
                "The part of the path shown: drag it to scroll; double-click to show all.",
            );
            if bar.double_clicked() {
                range = [0.0, duration];
            } else if bar.dragged() {
                let shift = bar.drag_delta().x / strip.width().max(1.0) * duration;
                range = zoomed(range, 0.0, 1.0, shift, duration);
            }
        }
        let playhead = self.playhead.1;
        if self.playing.get() && (playhead < range[0] || playhead > range[1]) {
            range = zoomed(range, 0.0, 1.0, playhead - range[0], duration);
        }
        self.zoom = (range != [0.0, duration]).then_some((k, range));
        range
    }

    /// The rows of path `k`'s keys: each one's time, and buttons to go to
    /// it, set it from the viewport and delete it.
    fn key_rows(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let saved = ctx.document().paths()[k].clone();
        let shown = self.shown(k, &saved);
        let mut action = None;
        let mut typing = false;
        egui::Grid::new("path keys")
            .num_columns(6)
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
                    let motion = ui.menu_button(motion_icon(key.motion), |ui| {
                        if let Some(motion) = motion_menu(ui, key.motion) {
                            action = Some(KeyAction::Motion(i, motion));
                            ui.close();
                        }
                    });
                    motion.response.on_hover_text(format!(
                        "How the camera moves through the key: {}.",
                        motion_name(key.motion)
                    ));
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
        if let Some(action) = action {
            self.act(ctx, k, &saved, action);
        }
    }

    /// A menu of the saved views, each of which becomes the key at the
    /// playhead (a new one, or the one there), and the camera goes to it.
    fn view_key_menu(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let path = ctx.document().paths()[k].clone();
        let views = ctx.document().views().to_vec();
        let (text, name) = match path::key_at(&path, self.playhead.1) {
            Some(_) => ("Update key from view", "Update Key"),
            None => ("Add key from view", "Add Key"),
        };
        let why_not = if views.is_empty() {
            Some("No saved views yet: View → Save View keeps the camera as one.")
        } else if !ctx.can_edit() {
            Some("Wait for the running job.")
        } else {
            None
        };
        let mut chosen = None;
        ui.add_enabled_ui(why_not.is_none(), |ui| {
            let menu = ui.menu_button(format!("{} {text}", icons::BOOKMARK_SIMPLE), |ui| {
                for view in &views {
                    if ui.button(&view.name).clicked() {
                        chosen = Some(view.pose);
                        ui.close();
                    }
                }
            });
            let tip = why_not.unwrap_or("A saved view's camera becomes the key at the playhead.");
            menu.response.on_hover_text(tip).on_disabled_hover_text(tip);
        });
        if let Some(pose) = chosen {
            let (keyed, i) = path::add_key(&path, self.playhead.1, pose);
            self.playing.set(false);
            self.playhead = (k, keyed.keys[i].time);
            self.went = Some(pose);
            ctx.move_camera(CameraMove::Go(pose));
            ctx.edit(
                name,
                Edit::ChangePath {
                    index: k,
                    path: keyed,
                },
            );
        }
    }

    /// The handles of path `k`'s keys' cameras (`path`, as shown): a dot at
    /// each eye, which moves the camera (looking at what it did) or, clicked,
    /// puts the playhead on its key; and a ring where the key at the playhead
    /// looks, which aims it. Both move across the viewport, in the plane
    /// through where they were facing it. Returns whether the pointer is on
    /// one or dragging one.
    fn key_handles(&mut self, ctx: &mut ToolContext<'_>, k: usize, path: &CameraPath) -> bool {
        let canvas = Canvas::of_tool(ctx);
        let current = path::key_at(path, self.playhead.1);
        let mut handles: Vec<(usize, Part, Vec3)> = path
            .keys
            .iter()
            .enumerate()
            .map(|(i, key)| (i, Part::Eye, key.pose.eye))
            .collect();
        if let Some(i) = current {
            let pose = path.keys[i].pose;
            canvas.line(
                &[pose.eye, pose.target],
                &Look {
                    color: PATH,
                    active: false,
                    size: KEY_SIZE,
                    name: None,
                },
            );
            handles.push((i, Part::Target, pose.target));
        }
        let (pointer, pressed, down) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed() && !i.modifiers.alt,
                i.pointer.primary_down(),
            )
        });
        // The nearest within reach; targets drawn last, so over eyes.
        let hovered = pointer.and_then(|pos| {
            handles
                .iter()
                .rev()
                .filter_map(|&(i, part, p)| Some((i, part, canvas.point(p)?.distance(pos))))
                .filter(|(.., d)| *d <= HANDLE_REACH)
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|(i, part, _)| (i, part))
        });
        for &(i, part, p) in &handles {
            let on = self
                .handle
                .map_or(hovered == Some((i, part)), |d| (d.key, d.part) == (i, part));
            canvas.handle(p, PATH, part == Part::Target, on);
        }
        if self.handle.is_none()
            && pressed
            && ctx.response().hovered()
            && ctx.can_edit()
            && let (Some((i, part)), Some(pos)) = (hovered, pointer)
        {
            let pose = path.keys[i].pose;
            self.handle = Some(HandleDrag {
                path: k,
                key: i,
                part,
                start: pose,
                now: pose,
                press: pos,
                moved: false,
            });
        }
        let Some(mut drag) = self.handle else {
            if hovered.is_some() {
                ctx.ui().ctx().set_cursor_icon(CursorIcon::Grab);
            }
            return hovered.is_some() && ctx.can_edit();
        };
        ctx.ui().ctx().set_cursor_icon(CursorIcon::Grabbing);
        if down {
            if let Some(pos) = pointer {
                drag.moved |= pos.distance(drag.press) > 3.0;
                if drag.moved {
                    drag.now = dragged_pose(ctx, &drag, pos).unwrap_or(drag.now);
                }
            }
            self.handle = Some(drag);
            return true;
        }
        self.handle = None;
        let saved = ctx.document().paths()[k].clone();
        if !drag.moved {
            // A click: the playhead to the key.
            if let Some(key) = saved.keys.get(drag.key) {
                self.playing.set(false);
                self.scrub(ctx, k, &saved, key.time);
            }
        } else if let Some(key) = saved.keys.get(drag.key)
            && key.pose != drag.now
        {
            let mut moved = saved.clone();
            moved.keys[drag.key].pose = drag.now;
            let name = match drag.part {
                Part::Eye => "Move Key Camera",
                Part::Target => "Aim Key Camera",
            };
            ctx.edit(
                name,
                Edit::ChangePath {
                    index: k,
                    path: moved,
                },
            );
        }
        true
    }

    /// Does what a key's row or menu asked for, on path `k` as `saved`.
    fn act(
        &mut self,
        ctx: &mut EditorContext<'_>,
        k: usize,
        saved: &CameraPath,
        action: KeyAction,
    ) {
        match action {
            KeyAction::Go(i) => self.go(ctx, k, saved, saved.keys[i].time),
            KeyAction::Set(i) => {
                let mut path = saved.clone();
                path.keys[i].pose = ctx.camera().pose();
                ctx.edit("Update Key", Edit::ChangePath { index: k, path });
            }
            KeyAction::Motion(i, motion) => {
                let path = path::with_motion(saved, i, motion);
                if path != *saved {
                    ctx.edit("Change Key Motion", Edit::ChangePath { index: k, path });
                }
            }
            KeyAction::Delete(i) => {
                if let Some(path) = path::remove_key(saved, i) {
                    ctx.edit("Delete Key", Edit::ChangePath { index: k, path });
                }
            }
        }
    }

    /// Path `k`'s duration, and a button that spreads the keys over it.
    fn duration_line(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let saved = ctx.document().paths()[k].clone();
        let mut spread = None;
        widgets::labeled_line(ui, "Duration", |ui| {
            self.duration_field(ui, ctx, k, Field::Section);
            spread = path::spread(&saved);
            let why_not = spread
                .is_none()
                .then_some("The keys reach the end already, or there's one.");
            let button = egui::Button::new(icons::ARROWS_OUT_LINE_HORIZONTAL);
            if !widgets::add_unless(ui, why_not, button)
                .on_hover_text(
                    "Spread the keys over the whole duration: their times stretch alike, \
                     the last to the end.",
                )
                .clicked()
            {
                spread = None;
            }
        });
        if let Some(path) = spread {
            ctx.edit("Spread Keys", Edit::ChangePath { index: k, path });
        }
    }

    /// The button that keys the viewport's camera at the playhead: a new
    /// key, or the one the playhead is on, updated.
    fn key_button(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
        let path = ctx.document().paths()[k].clone();
        let on = path::key_at(&path, self.playhead.1);
        let (text, name, tip) = match on {
            Some(_) => (
                format!("{} Update key", icons::ARROWS_CLOCKWISE),
                "Update Key",
                "The key at the playhead becomes the viewport's camera.",
            ),
            None => (
                format!("{} Add key", icons::PLUS),
                "Add Key",
                "The viewport's camera becomes a key at the playhead.",
            ),
        };
        // As wide either way, so the bar doesn't shift when it changes.
        let button = egui::Button::new(text).min_size(egui::vec2(104.0, 0.0));
        let why_not = (!ctx.can_edit()).then_some("Wait for the running job.");
        if widgets::add_unless(ui, why_not, button)
            .on_hover_text(tip)
            .clicked()
        {
            let camera = ctx.camera().pose();
            let (keyed, i) = path::add_key(&path, self.playhead.1, camera);
            self.playing.set(false);
            self.playhead = (k, keyed.keys[i].time);
            // The camera is on the path again, at its new key: it follows.
            self.went = Some(camera);
            ctx.edit(
                name,
                Edit::ChangePath {
                    index: k,
                    path: keyed,
                },
            );
        }
    }
}

/// How near (in points) the pointer catches a key's camera's handle.
const HANDLE_REACH: f32 = 8.0;

/// The part of a key's camera a handle moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Where it is, looking at what it did.
    Eye,
    /// What it looks at.
    Target,
}

/// A key's camera dragged by a handle: path `path`'s key `key`, its camera
/// when the press came (`start`) and now, and where the press was, in
/// the viewport; `moved` once the pointer has gone a few points from it (a
/// press let go before that is a click).
#[derive(Clone, Copy, Debug)]
struct HandleDrag {
    path: usize,
    key: usize,
    part: Part,
    start: ViewPose,
    now: ViewPose,
    press: Pos2,
    moved: bool,
}

/// The camera `drag` makes with the pointer at `pos`: its part moved as
/// far as the pointer has from the press, across the viewport (in the
/// plane through where the part started, facing the viewport's camera);
/// `None` for one that isn't a camera (an eye on its target).
fn dragged_pose(ctx: &ToolContext<'_>, drag: &HandleDrag, pos: Pos2) -> Option<ViewPose> {
    let camera = ctx.camera();
    let facing = (camera.target - camera.eye).normalize_or_zero();
    let rect = ctx.response().rect;
    let from = match drag.part {
        Part::Eye => drag.start.eye,
        Part::Target => drag.start.target,
    };
    let hit = |p: Pos2| {
        let (origin, direction) = pointer_ray(&ctx.view(), rect, p)?;
        on_plane(origin, direction, from, facing)
    };
    let moved = from + hit(pos)? - hit(drag.press)?;
    let pose = match drag.part {
        Part::Eye => ViewPose {
            eye: moved,
            ..drag.start
        },
        Part::Target => ViewPose {
            target: moved,
            ..drag.start
        },
    };
    pose.is_valid().then_some(pose)
}

/// Where the line from `origin` along `direction` meets the plane through
/// `point` facing `normal`; `None` along it.
fn on_plane(origin: Vec3, direction: Vec3, point: Vec3, normal: Vec3) -> Option<Vec3> {
    let along = direction.dot(normal);
    if along.abs() < 1e-6 {
        return None;
    }
    Some(origin + direction * ((point - origin).dot(normal) / along))
}

/// What a key's row asked for.
enum KeyAction {
    Go(usize),
    Set(usize),
    Motion(usize, KeyMotion),
    Delete(usize),
}

/// The motions a key can have, each with its glyph (as the timeline draws
/// it), name, and what it does.
const MOTIONS: [(KeyMotion, &str, &str, &str); 3] = [
    (
        KeyMotion::Smooth,
        icons::CIRCLE,
        "Smooth",
        "The camera goes on through the key without stopping (at the path's \
         first and last key, it starts and ends at rest).",
    ),
    (
        KeyMotion::Stop,
        icons::SQUARE,
        "Stop",
        "The camera slows down to a stop at the key, and starts off again.",
    ),
    (
        KeyMotion::Linear,
        icons::DIAMOND,
        "Linear",
        "The camera goes straight on to the keys on either side, at a steady speed.",
    ),
];

fn motion_icon(motion: KeyMotion) -> &'static str {
    MOTIONS.iter().find(|m| m.0 == motion).map_or("", |m| m.1)
}

fn motion_name(motion: KeyMotion) -> &'static str {
    MOTIONS.iter().find(|m| m.0 == motion).map_or("", |m| m.2)
}

/// The motions as a menu's entries, `now` checked; the one clicked.
fn motion_menu(ui: &mut egui::Ui, now: KeyMotion) -> Option<KeyMotion> {
    let mut chosen = None;
    for (motion, icon, name, what) in MOTIONS {
        let entry = egui::Button::selectable(motion == now, format!("{icon} {name}"));
        if ui.add(entry).on_hover_text(what).clicked() {
            chosen = Some(motion);
        }
    }
    chosen
}

/// Whether the viewport's camera `now` isn't where playing put it, `went`
/// (but for rounding: the camera keeps angles, not the eye).
fn moved_away(now: &ViewPose, went: &ViewPose) -> bool {
    let tolerance = went.distance() * 1e-3;
    now.eye.distance(went.eye) > tolerance
        || now.target.distance(went.target) > tolerance
        || (now.fov_y - went.fov_y).abs() > 1e-3
}

/// Where a timeline's parts and times are on screen.
struct Track {
    /// The ruler: seconds, and the playhead's handle.
    ruler: egui::Rect,
    /// The keys' lane, under the ruler.
    lane: egui::Rect,
    /// Under the lane, while zoomed in: the part of the path shown.
    strip: egui::Rect,
    /// Where times go from `from` to `to`: inside the rest by a key's
    /// half width.
    left: f32,
    right: f32,
    from: f32,
    to: f32,
    /// The path's length.
    end: f32,
}

impl Track {
    const RULER: f32 = 16.0;
    const LANE: f32 = 20.0;
    const STRIP: f32 = 6.0;
    /// How near (in points) a key catches the pointer, and the playhead.
    const CATCH: f32 = 7.0;

    /// The track in `rect` of a path `duration` long, showing the times
    /// `range`.
    fn new(rect: egui::Rect, duration: f32, [from, to]: [f32; 2]) -> Self {
        let (ruler, rest) = rect.split_top_bottom_at_y(rect.top() + Self::RULER);
        let (lane, strip) = rest.split_top_bottom_at_y(rest.top() + Self::LANE);
        let (left, right) = (rect.left() + 8.0, rect.right() - 8.0);
        Self {
            ruler,
            lane,
            strip: egui::Rect::from_x_y_ranges(left..=right, strip.y_range()),
            left,
            right,
            from,
            to,
            end: duration,
        }
    }

    fn x(&self, time: f32) -> f32 {
        self.left + (self.right - self.left) * (time - self.from) / (self.to - self.from)
    }

    fn time(&self, x: f32) -> f32 {
        let share = (x - self.left) / (self.right - self.left);
        (self.from + share * (self.to - self.from)).clamp(0.0, self.end)
    }

    /// The time at `x`, or a key's when one is near it.
    fn snapped(&self, path: &CameraPath, x: f32) -> f32 {
        path.keys
            .iter()
            .find(|k| (self.x(k.time) - x).abs() <= Self::CATCH)
            .map_or_else(|| self.time(x), |k| k.time)
    }

    /// The key whose diamond is under `pos`, the nearest one: only in the
    /// lane, so the ruler above always moves the playhead.
    fn key_under(&self, path: &CameraPath, pos: Pos2) -> Option<usize> {
        if !self.lane.contains(pos) {
            return None;
        }
        let distance = |k: &PathKey| (self.x(k.time) - pos.x).abs();
        let (i, key) = path
            .keys
            .iter()
            .enumerate()
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))?;
        (distance(key) <= Self::CATCH).then_some(i)
    }

    fn paint(&self, ui: &egui::Ui, path: &CameraPath, playhead: f32, hovered: Option<usize>) {
        let visuals = ui.visuals();
        let weak = visuals.weak_text_color();
        let strong = visuals.strong_text_color();
        if self.from > 0.0 || self.to < self.end {
            let strip = ui.painter_at(self.strip.expand(1.0));
            let bar = self.strip.shrink2(egui::vec2(0.0, 1.5));
            strip.rect_filled(bar, 2.0, visuals.extreme_bg_color);
            let at = |t: f32| bar.left() + bar.width() * t / self.end;
            let shown = egui::Rect::from_x_y_ranges(at(self.from)..=at(self.to), bar.y_range());
            strip.rect_filled(shown, 2.0, weak);
        }
        // Clipped where the times shown end, but for the playhead's handle
        // and keys' halves.
        let clip = egui::Rect::from_x_y_ranges(
            self.left - 7.0..=self.right + 7.0,
            self.ruler.top() - 2.0..=self.lane.bottom() + 2.0,
        );
        let painter = ui.painter_at(clip);
        self.paint_ruler(&painter, weak);
        // The lane: the camera moves from the first key to the last, and
        // holds still before and after.
        let y = self.lane.center().y;
        let at = |t: f32| egui::pos2(self.x(t), y);
        painter.line_segment([at(0.0), at(self.end)], Stroke::new(1.0, weak));
        if let (Some(first), Some(last)) = (path.keys.first(), path.keys.last()) {
            painter.line_segment(
                [at(first.time), at(last.time)],
                Stroke::new(2.0, PATH.gamma_multiply(0.7)),
            );
        }
        let on = path::key_at(path, playhead);
        for (i, key) in path.keys.iter().enumerate() {
            let r = if hovered == Some(i) { 6.5 } else { 5.0 };
            // The key at the playhead is ringed: the key button updates it.
            let edge = if on == Some(i) {
                Stroke::new(2.0, strong)
            } else {
                Stroke::new(1.0, visuals.extreme_bg_color)
            };
            painter.add(key_shape(at(key.time), r, key.motion, edge));
        }
        // The playhead: a line through both, with a handle in the ruler.
        let x = self.x(playhead);
        painter.line_segment(
            [
                egui::pos2(x, self.ruler.top() + 6.0),
                egui::pos2(x, self.lane.bottom()),
            ],
            Stroke::new(1.5, strong),
        );
        let top = self.ruler.top() + 1.0;
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(x - 5.0, top),
                egui::pos2(x + 5.0, top),
                egui::pos2(x + 5.0, top + 5.0),
                egui::pos2(x, top + 9.0),
                egui::pos2(x - 5.0, top + 5.0),
            ],
            strong,
            Stroke::NONE,
        ));
    }

    /// Ticks along the ruler's bottom, numbered in seconds where the
    /// numbers fit.
    fn paint_ruler(&self, painter: &egui::Painter, color: egui::Color32) {
        let width = self.right - self.left;
        let per_second = width / (self.to - self.from);
        // Numbers 32 points apart at least, a tick between each two.
        let step = [
            0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0,
        ]
        .into_iter()
        .find(|s| s * per_second >= 32.0)
        .unwrap_or(1200.0);
        let bottom = self.ruler.bottom();
        let font = egui::FontId::monospace(9.0);
        let half = step / 2.0;
        let first = (self.from / half).floor() as usize;
        let last = (self.to.min(self.end) / half).floor() as usize;
        for n in first..=last {
            // Rounded, so a tenth reads 0.3 rather than 0.30000001.
            let time = (n as f32 * half * 100.0).round() / 100.0;
            let x = self.x(time);
            let major = n % 2 == 0;
            let height = if major { 5.0 } else { 3.0 };
            painter.line_segment(
                [egui::pos2(x, bottom - height), egui::pos2(x, bottom)],
                Stroke::new(1.0, color),
            );
            if major {
                painter.text(
                    egui::pos2(x + 2.0, bottom - 4.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!("{time}"),
                    font.clone(),
                    color,
                );
            }
        }
    }
}

/// `range` (times shown on a path `end` long) zoomed by `factor` (under 1:
/// in) around the time `at`, then moved on by `shift` seconds; never less
/// than half a second, nor more than the path, nor past either end.
fn zoomed(range: [f32; 2], at: f32, factor: f32, shift: f32, end: f32) -> [f32; 2] {
    let span = (range[1] - range[0]).max(1e-3);
    let new = (span * factor).clamp(0.5f32.min(end), end);
    let from = (at - (at - range[0]) * new / span + shift).clamp(0.0, end - new);
    [from, from + new]
}

/// A key on the timeline: centered on `c`, `r` from it to its tips, shaped
/// by its motion as its glyph in [`MOTIONS`] is.
fn key_shape(c: Pos2, r: f32, motion: KeyMotion, edge: Stroke) -> egui::Shape {
    match motion {
        KeyMotion::Smooth => egui::Shape::Circle(egui::epaint::CircleShape {
            center: c,
            radius: r * 0.8,
            fill: PATH,
            stroke: edge,
        }),
        KeyMotion::Stop => egui::Shape::Rect(egui::epaint::RectShape::new(
            egui::Rect::from_center_size(c, egui::Vec2::splat(r * 1.5)),
            1.0,
            PATH,
            edge,
            egui::StrokeKind::Middle,
        )),
        KeyMotion::Linear => egui::Shape::convex_polygon(
            vec![
                c + egui::vec2(0.0, -r),
                c + egui::vec2(r, 0.0),
                c + egui::vec2(0.0, r),
                c + egui::vec2(-r, 0.0),
            ],
            PATH,
            edge,
        ),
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
        Some("The active camera path's length and keys: the cameras it goes through, and when.")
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
        Some(format!("{:.1} s", path.duration))
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_path(ctx) else {
            return;
        };
        self.duration_line(ui, ctx, k);
        ui.add_space(4.0);
        self.key_rows(ui, ctx, k);
        ui.add_space(4.0);
        self.view_key_menu(ui, ctx, k);
    }

    fn object_bar(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_path(ctx) else {
            return;
        };
        self.bar_shown = true;
        let time = self.time(k);
        let path = ctx.document().paths()[k].clone();
        self.tick(ui, ctx, k, &path);
        let (icon, tip) = if self.playing.get() {
            (icons::PAUSE, "Pause")
        } else {
            (icons::PLAY, "Play: the viewport's camera follows the path.")
        };
        if ui
            .add(egui::Button::new(icon).frame(false))
            .on_hover_text(tip)
            .clicked()
        {
            self.playing.set(!self.playing.get());
            if self.playing.get() {
                // From the start again, at the end.
                let from = if time >= path.duration { 0.0 } else { time };
                self.go(ctx, k, &path, from);
            }
        }
        let tip = if self.looping {
            "Loop is on: playing starts again from the beginning at the end."
        } else {
            "Loop: playing starts again from the beginning at the end."
        };
        if ui
            .add(egui::Button::selectable(self.looping, icons::REPEAT))
            .on_hover_text(tip)
            .clicked()
        {
            self.looping = !self.looping;
        }
        ui.label(egui::RichText::new(format!("{:.1} /", self.playhead.1)).monospace());
        self.duration_field(ui, ctx, k, Field::Bar);
        self.follow_button(ui, ctx, k, &path);
        // What's left of the room, less the key button's.
        let width = (ui.available_width() - 120.0).clamp(160.0, 640.0);
        self.timeline(ui, ctx, k, width);
        self.key_button(ui, ctx, k);
    }

    fn handles(&mut self, ctx: &mut ToolContext<'_>) -> bool {
        let Some(k) = active_path(ctx) else {
            self.active = None;
            self.handle = None;
            return false;
        };
        self.active = Some(k);
        if self.playing.get() {
            self.handle = None;
            return false;
        }
        let path = self.shown(k, &ctx.document().paths()[k]);
        draw_path(&Canvas::of_tool(ctx), &path, true);
        self.key_handles(ctx, k, &path)
    }

    fn pick(&mut self, ctx: &OverlayContext<'_>, pos: Pos2) -> Option<(ActiveObject, f32)> {
        if self.playing.get() {
            return None;
        }
        let canvas = Canvas::of_overlay(ctx);
        let paths = ctx.document().paths().iter().enumerate();
        paths
            .filter(|(_, path)| path.visible)
            .filter_map(|(k, path)| {
                let line = canvas.line_distance(&path::eye_line(path), pos);
                let keys = path
                    .keys
                    .iter()
                    .filter_map(|key| canvas.camera_distance(&key.pose, KEY_SIZE, pos));
                let nearest = line.into_iter().chain(keys).min_by(f32::total_cmp)?;
                Some((ActiveObject::Path(k), nearest))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        if !std::mem::take(&mut self.bar_shown) {
            self.playing.set(false);
        }
        // The handles run after this, while a path is active, and say which
        // one it is again.
        let active = self.active.take();
        if self.playing.get() {
            return;
        }
        let canvas = Canvas::of_overlay(ctx);
        for (k, path) in ctx.document().paths().iter().enumerate() {
            if path.visible && Some(k) != active {
                draw_path(&canvas, &self.shown(k, path), false);
            }
        }
    }
}

/// How far a key's camera's frame is drawn from its eye, as a share of the
/// distance to what it looks at.
const KEY_SIZE: f32 = 0.12;

/// Draws `path`: its eye's line, and a camera at each key; the active one
/// brighter, named at its first key.
fn draw_path(canvas: &Canvas<'_>, path: &CameraPath, active: bool) {
    let look = |name| Look {
        color: PATH,
        active,
        size: KEY_SIZE,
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
    fn the_timeline_zooms_around_the_pointer_and_stays_within_the_path() {
        let close =
            |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
        // In by half around 4 s: 4 s stays where it was, a fifth of the way.
        let r = zoomed([0.0, 20.0], 4.0, 0.5, 0.0, 20.0);
        assert!(close(r, [2.0, 12.0]), "{r:?}");
        // Out past the whole: the whole.
        assert_eq!(zoomed(r, 4.0, 10.0, 0.0, 20.0), [0.0, 20.0]);
        // Scrolled past the end: up to it.
        assert!(close(zoomed(r, 0.0, 1.0, 30.0, 20.0), [10.0, 20.0]));
        // Never under half a second.
        let r = zoomed([0.0, 20.0], 0.0, 1e-4, 0.0, 20.0);
        assert!((r[1] - r[0] - 0.5).abs() < 1e-5, "{r:?}");
    }

    #[test]
    fn a_ray_meets_a_plane_facing_it() {
        let hit = on_plane(
            Vec3::new(1.0, 2.0, 10.0),
            Vec3::NEG_Z,
            Vec3::new(0.0, 0.0, 3.0),
            Vec3::Z,
        );
        assert_eq!(hit, Some(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(
            on_plane(Vec3::ZERO, Vec3::X, Vec3::Z, Vec3::Z),
            None,
            "along it"
        );
    }

    #[test]
    fn new_paths_are_numbered_after_the_highest() {
        let path = |name: &str| CameraPath {
            name: name.into(),
            visible: true,
            duration: 1.0,
            keys: Vec::new(),
        };
        assert_eq!(next_name(&[]), "Path 1");
        assert_eq!(next_name(&[path("Path 4"), path("Drone")]), "Path 5");
    }
}
