//! The active path's object bar: the controls on either side of its
//! timeline (`timeline.rs`), which gets the room they leave.

#![expect(
    clippy::disallowed_methods,
    reason = "the timeline is as wide as the controls on its line leave room for, which a form doesn't tell"
)]

use gw_plugin_api::egui::{self, WidgetInfo, WidgetType};
use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::gw_core::camera_path::{CameraPath, KeyMotion};
use gw_plugin_api::{EditorContext, icons};
use gw_plugin_kit::widgets;

use super::{DURATION, DURATIONS, Field, MOTIONS, PathSection, change_duration, moved_away};
use crate::path;

impl PathSection {
    /// Path `k`'s bar: playing, the playhead's time and the path's length,
    /// Follow, the timeline and the key button.
    pub(super) fn bar(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>, k: usize) {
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

/// The motions as a menu's entries, `now` checked; the one clicked.
pub(super) fn motion_menu(ui: &mut egui::Ui, now: KeyMotion) -> Option<KeyMotion> {
    let mut chosen = None;
    for (motion, icon, name, what) in MOTIONS {
        let entry = egui::Button::selectable(motion == now, format!("{icon} {name}"));
        if ui.add(entry).on_hover_text(what).clicked() {
            chosen = Some(motion);
        }
    }
    chosen
}
