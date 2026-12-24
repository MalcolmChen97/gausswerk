//! Where a line dragged in a list or a tree would land, for the drags of
//! egui's [`egui::DragAndDrop`]: worked out from the line under the pointer,
//! and shown on it.

use gw_plugin_api::egui::{self, Rect, Vec2};

/// How opaque the lines a dragged one can't be dropped on are drawn, so that
/// those it can stand out.
pub const UNDROPPABLE_OPACITY: f32 = 0.35;

/// Where on a line another is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPlace {
    Above,
    Onto,
    Below,
}

impl DropPlace {
    /// The place on the line at `rect` under a pointer at height `y`: above
    /// or below it if it takes others `beside` it, on it if it takes them
    /// `onto` it, and by the quarters at its edges if both.
    pub fn at(rect: Rect, y: f32, beside: bool, onto: bool) -> Option<Self> {
        let t = (y - rect.top()) / rect.height().max(1.0);
        match (beside, onto) {
            (false, false) => None,
            (false, true) => Some(Self::Onto),
            (true, true) if (0.25..=0.75).contains(&t) => Some(Self::Onto),
            (true, _) if t < 0.5 => Some(Self::Above),
            (true, _) => Some(Self::Below),
        }
    }

    /// Shows it on the line at `rect`, with `hint`, what letting go does,
    /// beside the pointer (nothing if it's empty).
    pub fn show(self, ui: &egui::Ui, rect: Rect, hint: &str) {
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop place"));
        let painter = ui.ctx().layer_painter(layer);
        let visuals = ui.visuals();
        let stroke = visuals.selection.stroke;
        let line = |y| painter.hline(rect.x_range(), y, egui::Stroke::new(2.0, stroke.color));
        match self {
            Self::Onto => painter.rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside),
            Self::Above => line(rect.top()),
            Self::Below => line(rect.bottom()),
        };
        let Some(pointer) = ui.ctx().pointer_interact_pos().filter(|_| !hint.is_empty()) else {
            return;
        };
        // On the side with more room: panels are often at the window's
        // right edge.
        let (offset, align) = if pointer.x > ui.ctx().content_rect().center().x {
            (-14.0, egui::Align2::RIGHT_CENTER)
        } else {
            (14.0, egui::Align2::LEFT_CENTER)
        };
        let color = visuals.strong_text_color();
        let galley =
            painter.layout_no_wrap(hint.to_owned(), egui::FontId::proportional(12.0), color);
        let margin = Vec2::new(5.0, 3.0);
        let size = galley.size() + 2.0 * margin;
        let label = align.anchor_size(pointer + Vec2::new(offset, 0.0), size);
        let (fill, border) = (visuals.window_fill, visuals.window_stroke);
        painter.rect(label, 3.0, fill, border, egui::StrokeKind::Inside);
        painter.galley(label.min + margin, galley, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_split_by_what_it_takes() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 10.0), Vec2::new(100.0, 20.0));
        let at = |y, beside, onto| DropPlace::at(rect, y, beside, onto);
        assert_eq!(at(12.0, true, true), Some(DropPlace::Above));
        assert_eq!(at(20.0, true, true), Some(DropPlace::Onto));
        assert_eq!(at(28.0, true, true), Some(DropPlace::Below));
        // Without the middle, the halves.
        assert_eq!(at(19.0, true, false), Some(DropPlace::Above));
        assert_eq!(at(21.0, true, false), Some(DropPlace::Below));
        assert_eq!(at(12.0, false, true), Some(DropPlace::Onto));
        assert_eq!(at(20.0, false, false), None);
    }
}
