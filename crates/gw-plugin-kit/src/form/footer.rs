//! A footer, which stays at a panel's bottom while what's above it scrolls.

use gw_plugin_api::egui;

use super::draw::draw_part;
use super::seen::{Seen, View};
use super::{Event, Widget, WidgetKind};

/// The least height a list has over a footer, and what a footer is taken to
/// need until it's been drawn.
const LEAST_HEIGHT: f32 = 64.0;

pub(super) fn has_one(widgets: &[Widget]) -> bool {
    widgets.iter().any(|w| w.kind == WidgetKind::Footer)
}

/// Draws a panel's widgets, scrolled if they don't fit but for the footer.
pub(super) fn draw_over_footer(
    ui: &mut egui::Ui,
    widgets: &mut [Widget],
    view: &View<'_>,
    seen: &mut Seen,
    events: &mut Vec<Event>,
) {
    // On a line there's nothing to scroll, and a scroll area would take all of it.
    if ui.layout().is_horizontal() {
        return draw_part(ui, widgets, view, true, events);
    }
    let footer = widgets.iter().position(|w| w.kind == WidgetKind::Footer);
    let (list, footer) = widgets.split_at_mut(footer.unwrap_or(widgets.len()));
    // Widgets take the width they're given, which a scroll area otherwise
    // widens to its widest content.
    let width = ui.available_width();
    let mut area = egui::ScrollArea::vertical();
    if !footer.is_empty() {
        let room = room(ui) - seen.footer.unwrap_or(LEAST_HEIGHT);
        area = area.max_height(room.max(LEAST_HEIGHT));
    }
    area.show(ui, |ui| {
        ui.set_max_width(width);
        draw_part(ui, list, view, true, events);
    });
    if footer.is_empty() {
        return;
    }
    let top = ui.cursor().top();
    draw_part(ui, footer, view, true, events);
    let height = Some(ui.cursor().top() - top);
    if std::mem::replace(&mut seen.footer, height) != height {
        ui.ctx().request_repaint();
    }
}

/// The height the panel has. The app scrolls its pages, and there's no end to
/// the room in a scroll area: it's what shows of it then. No more than that when
/// it's scrolled, or the room would grow as it scrolls, without end.
fn room(ui: &egui::Ui) -> f32 {
    let available = ui.available_height();
    if available.is_finite() {
        return available;
    }
    let shown = ui.clip_rect();
    (shown.bottom() - ui.cursor().top()).min(shown.height())
}
