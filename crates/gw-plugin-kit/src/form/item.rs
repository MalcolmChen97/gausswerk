//! Lists' and trees' lines: items, which are clicked, dragged onto each other
//! and have menus, and the branches they fold under.

use gw_plugin_api::egui::collapsing_header::CollapsingState;
use gw_plugin_api::egui::{self, Vec2};

use super::seen::View;
use super::{Branch, Fold, Widget};
pub use crate::dropping::DropPlace as Place;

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
    /// What the code of a [`Form`](super::Form) knows it by, for drops on it.
    pub key: usize,
    /// Scrolled to as this comes on, until it's in full view.
    pub reveal: bool,
}

/// Whether `item` takes one dragged as `kind`, above, below or on it.
pub(super) fn takes(item: &Item, kind: &str) -> bool {
    item.beside.iter().any(|k| k == kind) || item.onto.iter().any(|(k, _)| k == kind)
}

/// Where an item was let go: on the one with id `target`, whose [`Item::key`]
/// is `key`.
#[derive(Clone, Debug, PartialEq)]
pub struct Dropped {
    pub target: String,
    pub key: usize,
    pub place: Place,
}

/// What's carried while an item is dragged.
pub(super) struct Dragged {
    /// The view it's of: ids and kinds mean nothing in another.
    pub(super) view: egui::Id,
    id: String,
    pub(super) kind: String,
}

/// What the user did to an item.
pub(super) enum Did {
    /// Or began to drag it, which picks it as a click does.
    Clicked { twice: bool },
    /// Item `id` was let go on this one.
    Took { id: String, place: Place },
}

/// Draws `item`, named `id` in the view `view`, and returns its response and
/// what was done to it.
pub(super) fn draw_item(
    ui: &mut egui::Ui,
    (view, id): (&View<'_>, &str),
    label: &str,
    item: &Item,
) -> (egui::Response, Option<Did>) {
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
            view: view.id,
            id: id.to_owned(),
            kind: kind.clone(),
        });
    }
    view.show_item(ui, id, &response);
    if response.clicked() || response.drag_started() {
        let twice = response.double_clicked();
        return (response, Some(Did::Clicked { twice }));
    }
    let took = view.carried.as_ref().and_then(|dragged| {
        // Dropped on itself, it stays where it is.
        if dragged.id == id {
            return None;
        }
        let onto = item.onto.iter().find(|(kind, _)| *kind == dragged.kind);
        let onto = onto.map(|(_, hint)| hint.as_str());
        let beside = item.beside.contains(&dragged.kind);
        // Its whole line, what's beside it included.
        let line = egui::Rect::from_x_y_ranges(view.across, response.rect.y_range());
        let place = drop_target(ui, line, beside, onto)?;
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
    let place = Place::at(rect, pointer.y, beside, onto.is_some())?;
    let hint = onto.filter(|_| place == Place::Onto);
    place.show(ui, rect, hint.unwrap_or("Move here"));
    Some(place)
}

/// Draws a branch, which opens if `unfold`: `contents` holds its line and what's
/// under it, and `draw` draws a part of them, told whether it's what's under it.
/// Returns whether that shows, too.
pub(super) fn draw_branch(
    ui: &mut egui::Ui,
    (branch, unfold): (Branch, bool),
    contents: &mut [Widget],
    mut draw: impl FnMut(&mut egui::Ui, &mut [Widget], bool),
) -> (egui::Response, bool) {
    let line = super::draw::group_len(contents);
    let (line, under) = contents.split_at_mut(line);
    if under.is_empty() && !branch.unwritten {
        let line = ui.horizontal(|ui| {
            // Lined up with the lines that have an arrow.
            ui.add_space(ui.spacing().indent);
            draw(ui, line, false);
        });
        return (line.response, false);
    }
    let id = ui.id().with("branch");
    let open = branch.fold != Fold::Closed;
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, open);
    if unfold {
        state.set_open(true);
    }
    let header = state.show_header(ui, |ui| draw(ui, line, false));
    let (_, response, body) = header.body(|ui| draw(ui, under, true));
    // One that closes shows until it has.
    let open = CollapsingState::load(ui.ctx(), id).is_some_and(|state| state.is_open());
    (response.response, open || body.is_some())
}
