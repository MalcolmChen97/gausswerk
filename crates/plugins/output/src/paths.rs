//! Camera paths (`gw_core::camera_path`): View → New Camera Path starts
//! one at the viewport's camera. The active path's timeline is the object
//! bar (playhead, Follow, keys dragged in time, zoom), its Keys section
//! holds exact times, and its keys' cameras have handles in the viewport
//! (`handles.rs`). Follow turns off when the camera moves, so a shot framed
//! for a key stays while the playhead moves. Every visible path is drawn as
//! its eye's line with a camera per key, except while one plays: the
//! viewport is its camera then. The motion is `path.rs`'s.

use std::ops::RangeInclusive;

use gw_plugin_api::egui::{self, Pos2, WidgetInfo, WidgetType};
use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::gw_core::camera_path::{CameraPath, KeyMotion, PathKey};
use gw_plugin_api::gw_core::saved_view::ViewPose;
use gw_plugin_api::{
    ActiveObject, Answer, AppliesTo, CameraMove, EditorContext, Menu, MenuAbout, MenuItem,
    OverlayContext, Panel, PanelAbout, PanelKind, RequestId, Role, Section, SectionGroup,
    SectionRow, ToolContext, icons,
};
use gw_plugin_kit::form::{self, Decimals, Draft, Form};
use gw_plugin_kit::widgets;

use crate::draw::{Canvas, Look, PATH, Playing};
use crate::handles::{CameraHandles, Outcome, Part};
use crate::path;

mod timeline;

/// How long a new path is, in seconds.
const NEW_DURATION: f32 = 10.0;

/// The name a new path gets: "Path" and the number after the highest one
/// so named.
pub(crate) fn next_name(paths: &[CameraPath]) -> String {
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
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            group: "saved views",
            // On the tools rail, with the saved views: paths are made to render.
            role: Some(Role::Output),
            icon: icons::PATH,
            description: "Starts a camera path at the viewport's camera: move the playhead on its \
                          timeline, frame the next view, and add it as a key.",
            keywords: &[
                "fly-through",
                "flythrough",
                "animation",
                "keyframe",
                "timeline",
                "camera",
                "video",
            ],
            order: 310,
            ..MenuAbout::new("new-camera-path", "New Camera Path", Menu::View)
        }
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
        let edit = Edit::Batch(vec![Edit::AddPath { path }, Edit::deselect_all()]);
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
    /// The handles of the active path's keys' cameras.
    handles: CameraHandles,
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
    pub(crate) fn new(playing: Playing) -> Self {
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
            handles: CameraHandles::default(),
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
        if let Some((i, pose)) = self.handles.dragged(k)
            && let Some(key) = path.keys.get_mut(i)
        {
            key.pose = pose;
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
            "The camera follows the playhead. Turn it off, or move the camera, and the playhead \
             moves alone, so a shot framed for a key stays."
        } else {
            "The playhead moves alone: the camera stays as it is, for a key. Turn it on to put the \
             camera on the path, following the playhead."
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
                    .range(DURATIONS)
                    .speed(0.05)
                    .max_decimals(2)
                    .suffix(" s"),
            )
            .on_hover_text(DURATION);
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
            if p == k {
                change_duration(ctx, k, seconds);
            }
        }
    }

    /// The rows of path `k`'s keys: each one's time, and buttons to go to
    /// it, set it from the viewport and delete it.
    fn key_lines(
        &mut self,
        form: &mut Form,
        ctx: &mut EditorContext<'_>,
        k: usize,
        [saved, shown]: [&CameraPath; 2],
    ) {
        let mut action = None;
        for (i, key) in shown.keys.iter().enumerate() {
            let mut line = |form: &mut Form| {
                form.reading(format!("{}", i + 1));
                let time = form.draft(&key.time, |form, time| {
                    form.number("", time)
                        .speed(0.02)
                        .decimals(Decimals::AtMost(2))
                        .unit(" s");
                });
                // From the right end, so they're in columns whatever the time's width.
                form.at_end(|form| action = action.take().or(key_buttons(form, shown, i)));
                time
            };
            let mut time = Draft::Same;
            form.scope(i, |form| form.row(|form| time = line(form)));
            match time {
                Draft::Same => {}
                Draft::Held(time) => self.typed = Some((k, i, time)),
                Draft::Made(time) => {
                    let path = path::retime(saved, i, time);
                    if path != *saved {
                        ctx.edit("Change Key Time", Edit::ChangePath { index: k, path });
                    }
                }
            }
        }
        if let Some(action) = action {
            self.act(ctx, k, saved, action);
        }
    }

    /// A menu of the saved views, each of which becomes the key at the
    /// playhead (a new one, or the one there), and the camera goes to it.
    fn view_key_menu(&mut self, form: &mut Form, ctx: &mut EditorContext<'_>, k: usize) {
        let document = ctx.document();
        let (path, views) = (&document.paths()[k], document.views());
        let (text, name) = match path::key_at(path, self.playhead.1) {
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
        form.menu_button(format!("{} {text}", icons::BOOKMARK_SIMPLE), |form| {
            for (i, view) in views.iter().enumerate() {
                if form.scope(i, |form| form.button(&view.name).clicked()) {
                    chosen = Some(view.pose);
                }
            }
        })
        .hint("A saved view's camera becomes the key at the playhead.")
        .unless(why_not);
        if let Some(pose) = chosen {
            let (path, i) = path::add_key(path, self.playhead.1, pose);
            self.playing.set(false);
            self.playhead = (k, path.keys[i].time);
            self.went = Some(pose);
            ctx.move_camera(CameraMove::Go(pose));
            ctx.edit(name, Edit::ChangePath { index: k, path });
        }
    }

    /// The handles of path `k`'s keys' cameras (`path`, as shown): a dot
    /// at each eye, which moves the camera or, clicked, puts the playhead
    /// on its key; and a ring where the key at the playhead looks, which
    /// aims it. Returns whether the pointer is on one or dragging one.
    fn key_handles(&mut self, ctx: &mut ToolContext<'_>, k: usize, path: &CameraPath) -> bool {
        let current = path::key_at(path, self.playhead.1);
        let cameras: Vec<ViewPose> = path.keys.iter().map(|key| key.pose).collect();
        let (hot, outcome) = self
            .handles
            .run(ctx, k, &cameras, |i| Some(i) == current, PATH);
        let saved = ctx.document().paths()[k].clone();
        match outcome {
            Some(Outcome::Clicked(i)) => {
                if let Some(key) = saved.keys.get(i) {
                    self.playing.set(false);
                    self.scrub(ctx, k, &saved, key.time);
                }
            }
            Some(Outcome::Moved { camera, part, pose })
                if saved.keys.get(camera).is_some_and(|key| key.pose != pose) =>
            {
                let mut moved = saved.clone();
                moved.keys[camera].pose = pose;
                let name = match part {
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
            Some(Outcome::Moved { .. }) | None => {}
        }
        hot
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
    fn duration_line(
        &mut self,
        form: &mut Form,
        ctx: &mut EditorContext<'_>,
        k: usize,
        [saved, shown]: [&CameraPath; 2],
    ) {
        let mut duration = Draft::Same;
        let mut spread = path::spread(saved);
        form.labeled_row("Duration", |form| {
            duration = form.draft(&shown.duration, |form, seconds| {
                form.number("", seconds)
                    .limits(DURATIONS)
                    .speed(0.05)
                    .decimals(Decimals::AtMost(2))
                    .unit(" s")
                    .hint(DURATION);
            });
            let why_not = spread
                .is_none()
                .then_some("The keys reach the end already, or there's one.");
            let button = form
                .icon_button(
                    icons::ARROWS_OUT_LINE_HORIZONTAL,
                    "Spread the keys over the whole duration: their times stretch alike, the last \
                     to the end.",
                )
                .unless(why_not);
            if !button.clicked() {
                spread = None;
            }
        });
        match duration {
            Draft::Same => {}
            Draft::Held(seconds) => self.duration = Some((k, Field::Section, seconds)),
            Draft::Made(seconds) => change_duration(ctx, k, seconds),
        }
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

/// How long a path can be, in seconds.
const DURATIONS: RangeInclusive<f64> = 0.1..=3600.0;

/// What a path's duration is, for its fields.
const DURATION: &str = "How long the path is. Keys stay where they are; a length that ends before \
                        the last key squeezes them in.";

/// Makes path `k` `seconds` long.
fn change_duration(ctx: &mut EditorContext<'_>, k: usize, seconds: f32) {
    let saved = &ctx.document().paths()[k];
    let path = path::with_duration(saved, seconds);
    if path != *saved && path.is_valid() {
        ctx.edit("Change Path Duration", Edit::ChangePath { index: k, path });
    }
}

/// The buttons of key `i` of `path`, from the last to the first, and what was
/// asked of them.
fn key_buttons(form: &mut Form, path: &CameraPath, i: usize) -> Option<KeyAction> {
    let mut action = None;
    let only = (path.keys.len() < 2).then_some("A path keeps one key at least.");
    let delete = form.icon_button(icons::TRASH, "Delete the key.");
    if delete.unless(only).clicked() {
        action = Some(KeyAction::Delete(i));
    }
    let set = "Make the key the viewport's camera as it is now.";
    if form.icon_button(icons::ARROWS_CLOCKWISE, set).clicked() {
        action = Some(KeyAction::Set(i));
    }
    if form.icon_button(icons::SIGN_IN, "Go to the key.").clicked() {
        action = Some(KeyAction::Go(i));
    }
    let now = path.keys[i].motion;
    form.menu_button(motion_icon(now), |form| {
        for (motion, icon, name, what) in MOTIONS {
            let item = form.item(format!("{icon} {name}"), motion == now);
            if item.hint(what).clicked() {
                action = Some(KeyAction::Motion(i, motion));
            }
        }
    })
    .hint(format!(
        "How the camera moves through the key: {}.",
        motion_name(now)
    ));
    action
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

impl Panel for PathSection {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Section(Section {
                applies_to: AppliesTo::PATHS,
                bar: true,
                ..Section::new(SectionGroup::Placement)
            }),
            icon: icons::PATH,
            description: "The active camera path's length and keys: the cameras it goes through, and when.",
            keywords: &[
                "path",
                "keyframe",
                "timeline",
                "duration",
                "camera",
                "fly-through",
            ],
            order: 0,
            ..PanelAbout::new("keys", "Keys")
        }
    }

    fn row(&self, ctx: &EditorContext<'_>) -> SectionRow {
        let path = active_path(ctx).and_then(|i| ctx.document().paths().get(i));
        SectionRow {
            summary: path.map(|path| format!("{:.1} s", path.duration)),
            ..SectionRow::default()
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let Some(k) = active_path(ctx) else {
            return;
        };
        let saved = ctx.document().paths()[k].clone();
        // What was being typed here is said again while it is, and the fields
        // have it themselves.
        self.typed = None;
        if matches!(self.duration, Some((_, Field::Section, _))) {
            self.duration = None;
        }
        let shown = self.shown(k, &saved);
        form::show(ui, |form| {
            let paths = [&saved, &shown];
            self.duration_line(form, ctx, k, paths);
            self.key_lines(form, ctx, k, paths);
            self.view_key_menu(form, ctx, k);
        });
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
            self.handles.reset();
            return false;
        };
        self.active = Some(k);
        if self.playing.get() {
            self.handles.reset();
            return false;
        }
        let path = self.shown(k, &ctx.document().paths()[k]);
        draw_path(&Canvas::of_tool(ctx), &path, true);
        self.key_handles(ctx, k, &path)
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        self.handles.answered(id, &answer);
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
