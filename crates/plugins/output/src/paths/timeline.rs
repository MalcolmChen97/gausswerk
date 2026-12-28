//! The active path's timeline, the object bar: a ruler where the playhead
//! is pressed or dragged, the keys below it dragged in time, and zooming
//! around the pointer.

#![expect(
    clippy::disallowed_methods,
    reason = "a timeline (keys dragged in time, zooming around the pointer) is no widget of a form's"
)]

use gw_plugin_api::egui::{self, CursorIcon, Pos2, Sense, Stroke, WidgetInfo, WidgetType};
use gw_plugin_api::gw_core::Edit;
use gw_plugin_api::gw_core::camera_path::{CameraPath, KeyMotion, PathKey};
use gw_plugin_api::{EditorContext, icons};
use gw_plugin_kit::widgets;

use super::bar::motion_menu;
use super::{KeyAction, PathSection};
use crate::draw::PATH;
use crate::path;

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
/// by its motion as its glyph in [`super::MOTIONS`] is.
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

impl PathSection {
    /// The timeline of path `k`: a ruler on top, where pressing or dragging
    /// moves the playhead (snapping to keys near it), and the keys as
    /// diamonds below it, to drag in time or click to go to.
    pub(super) fn timeline(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut EditorContext<'_>,
        k: usize,
        width: f32,
    ) {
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
}
