//! Lists' and trees' lines: items, which are clicked, dragged onto each other
//! and have menus, and the branches they fold under.

use gw_plugin_api::egui::collapsing_header::CollapsingState;
use gw_plugin_api::egui::{self, Vec2};

use super::Widget;

/// A line of a list or a tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub picked: bool,
    /// At its right end.
    pub detail: String,
    pub dim: bool,
    /// Its glyph.
    pub icon: Option<&'static str>,
    /// What it's dragged as, if it can be.
    pub drag: Option<String>,
    /// The kinds that can be dropped above and below it.
    pub beside: Vec<String>,
    /// The kinds that can be dropped on it, with what that does.
    pub onto: Vec<(String, String)>,
}

/// Where an item was let go: on the one with id `target`.
#[derive(Clone, Debug, PartialEq)]
pub struct Dropped {
    pub target: String,
    pub place: Place,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Above,
    Onto,
    Below,
}

/// What's carried while an item is dragged.
struct Dragged {
    /// The view it's of: ids and kinds mean nothing in another.
    view: egui::Id,
    id: String,
    kind: String,
}

/// How opaque the items a dragged one can't be dropped on are drawn.
const UNDROPPABLE_OPACITY: f32 = 0.35;

/// What the user did to an item.
pub(super) enum Did {
    Clicked {
        twice: bool,
    },
    /// Item `id` was let go on this one.
    Took {
        id: String,
        place: Place,
    },
}

/// Draws `item`, named `id` in the view `view`, and returns its response and
/// what was done to it.
pub(super) fn draw_item(
    ui: &mut egui::Ui,
    (view, id): (egui::Id, &str),
    label: &str,
    item: &Item,
) -> (egui::Response, Option<Did>) {
    let carried =
        egui::DragAndDrop::payload::<Dragged>(ui.ctx()).filter(|dragged| dragged.view == view);
    let onto = |kind: &str| item.onto.iter().find(|(k, _)| k == kind);
    if let Some(dragged) = &carried
        && !item.beside.contains(&dragged.kind)
        && onto(&dragged.kind).is_none()
    {
        ui.multiply_opacity(UNDROPPABLE_OPACITY);
    }
    let text = |text: String| {
        let text = egui::RichText::new(text);
        if item.dim { text.weak() } else { text }
    };
    let shown = match item.icon {
        Some(icon) => format!("{icon}  {label}"),
        None => label.to_owned(),
    };
    let sense = match item.drag {
        Some(_) => egui::Sense::click_and_drag(),
        None => egui::Sense::click(),
    };
    let response = ui.add(
        egui::Button::selectable(item.picked, text(shown))
            // If only an empty one, it keeps the label at the left.
            .right_text(text(item.detail.clone()))
            .min_size(Vec2::new(ui.available_width(), 0.0))
            .sense(sense),
    );
    // Named without its icon's glyph, and without the space egui puts before an
    // empty detail.
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let name = format!("{label} {}", item.detail);
        let kind = egui::WidgetType::SelectableLabel;
        egui::WidgetInfo::selected(kind, enabled, item.picked, name.trim_end())
    });
    if let Some(kind) = &item.drag {
        response.dnd_set_drag_payload(Dragged {
            view,
            id: id.to_owned(),
            kind: kind.clone(),
        });
    }
    if response.clicked() {
        let twice = response.double_clicked();
        return (response, Some(Did::Clicked { twice }));
    }
    let took = carried.and_then(|dragged| {
        // Dropped on itself, it stays where it is.
        if dragged.id == id {
            return None;
        }
        let onto = onto(&dragged.kind).map(|(_, hint)| hint.as_str());
        let beside = item.beside.contains(&dragged.kind);
        let place = drop_target(ui, response.rect, beside, onto)?;
        let released = ui.input(|i| i.pointer.any_released());
        released.then(|| {
            egui::DragAndDrop::clear_payload(ui.ctx());
            Did::Took {
                id: dragged.id.clone(),
                place,
            }
        })
    });
    (response, took)
}

/// Where on the item at `rect` the pointer would drop what it carries, shown
/// there and beside the pointer: above and below it if `beside`, and on it
/// if `onto` says what that does.
fn drop_target(ui: &egui::Ui, rect: egui::Rect, beside: bool, onto: Option<&str>) -> Option<Place> {
    let pointer = ui.ctx().pointer_interact_pos()?;
    if !rect.intersect(ui.clip_rect()).contains(pointer) {
        return None;
    }
    let t = (pointer.y - rect.top()) / rect.height().max(1.0);
    let middle = !beside || (0.25..=0.75).contains(&t);
    let (place, hint) = match onto {
        Some(hint) if middle => (Place::Onto, hint),
        _ if !beside => return None,
        _ if t < 0.5 => (Place::Above, "Move here"),
        _ => (Place::Below, "Move here"),
    };
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("sandboxed item drop"),
    ));
    let visuals = ui.visuals();
    let stroke = visuals.selection.stroke;
    let line = |y| painter.hline(rect.x_range(), y, egui::Stroke::new(2.0, stroke.color));
    match place {
        Place::Onto => painter.rect_stroke(rect, 3.0, stroke, egui::StrokeKind::Inside),
        Place::Above => line(rect.top()),
        Place::Below => line(rect.bottom()),
    };
    if hint.is_empty() {
        return Some(place);
    }
    // Beside the pointer, on the side with more room (panels are often at
    // the window's right edge).
    let (offset, align) = if pointer.x > ui.ctx().content_rect().center().x {
        (-14.0, egui::Align2::RIGHT_CENTER)
    } else {
        (14.0, egui::Align2::LEFT_CENTER)
    };
    let color = visuals.strong_text_color();
    let galley = painter.layout_no_wrap(hint.to_owned(), egui::FontId::proportional(12.0), color);
    let margin = Vec2::new(5.0, 3.0);
    let label = align.anchor_size(
        pointer + Vec2::new(offset, 0.0),
        galley.size() + 2.0 * margin,
    );
    painter.rect(
        label,
        3.0,
        visuals.window_fill,
        visuals.window_stroke,
        egui::StrokeKind::Inside,
    );
    painter.galley(label.min + margin, galley, color);
    Some(place)
}

/// Draws a branch: `contents` holds its line and what's under it, and `draw`
/// draws a part of them.
pub(super) fn draw_branch(
    ui: &mut egui::Ui,
    open: bool,
    contents: &mut [Widget],
    mut draw: impl FnMut(&mut egui::Ui, &mut [Widget]),
) -> egui::Response {
    let line = super::draw::group_len(contents);
    let (line, under) = contents.split_at_mut(line);
    if under.is_empty() {
        return ui
            .horizontal(|ui| {
                // Lined up with the lines that have an arrow.
                ui.add_space(ui.spacing().indent);
                draw(ui, line);
            })
            .response;
    }
    let id = ui.id().with("branch");
    let state = CollapsingState::load_with_default_open(ui.ctx(), id, open);
    let header = state.show_header(ui, |ui| draw(ui, line));
    let (_, response, _) = header.body(|ui| draw(ui, under));
    response.response
}
