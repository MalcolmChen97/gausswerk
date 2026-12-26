//! Widgets' menus: taken out of a view's list of widgets, and drawn.

use gw_plugin_api::egui;

use super::draw::{group_len, warning_text};
use super::seen::{Opened, View};
use super::{Event, Value, Widget, WidgetKind, WidgetMenu};

/// `widgets` (a [`check`](super::check)ed view) with each menu in it given to
/// the widget it's of.
pub fn attach(widgets: Vec<Widget>) -> Vec<Widget> {
    let mut shown: Vec<Widget> = Vec::with_capacity(widgets.len());
    // Where each widget is in `shown`.
    let mut places = Vec::with_capacity(widgets.len());
    // The menu being read: its widget in `shown`, and the groups open in it,
    // itself included.
    let mut menu: Option<(usize, isize)> = None;
    for widget in widgets {
        places.push(shown.len());
        if let Some((of, depth)) = &mut menu {
            *depth += widget.kind.opens();
            match *depth {
                0 => menu = None,
                _ => match &mut shown[*of].menu {
                    WidgetMenu::Widgets(menu) => menu.push(widget),
                    menu => *menu = WidgetMenu::Widgets(vec![widget]),
                },
            }
        } else if let WidgetKind::Menu(of) = widget.kind {
            menu = Some((places[of], 1));
        } else {
            shown.push(widget);
        }
    }
    shown
}

/// Shows the menu of `widget`, just drawn, while it's open.
pub(super) fn show(
    response: &egui::Response,
    widget: &mut Widget,
    view: &View<'_>,
    events: &mut Vec<Event>,
) {
    let at_click = matches!(widget.kind, WidgetKind::Button(_));
    let mut now = view.now.borrow_mut();
    match &mut widget.menu {
        WidgetMenu::None => {}
        WidgetMenu::Unwritten => {
            if response.secondary_clicked() || at_click && response.clicked() {
                now.opened = Some(Opened {
                    id: widget.id.clone(),
                    response: response.clone(),
                    at_click,
                });
            }
        }
        WidgetMenu::Widgets(menu) => {
            if show_open(response, menu, at_click, events) {
                now.menu = Some(widget.id.clone());
            }
        }
    }
}

/// Shows the menu `menu` of the widget `response` is of while it's open: at a
/// right click, or with `at_click` at a click too. Returns whether it is.
pub(super) fn show_open(
    response: &egui::Response,
    menu: &mut [Widget],
    at_click: bool,
    events: &mut Vec<Event>,
) -> bool {
    let popup = if at_click {
        let open = response.clicked() || response.secondary_clicked();
        egui::Popup::menu(response).open_memory(open.then_some(egui::SetOpenCommand::Toggle))
    } else {
        egui::Popup::context_menu(response)
    };
    popup.show(|ui| draw(ui, menu, events)).is_some()
}

/// Draws a menu's widgets, those [`check`](super::check) lets in one.
fn draw(ui: &mut egui::Ui, widgets: &mut [Widget], events: &mut Vec<Event>) {
    let held = ui.input(|i| i.modifiers);
    let mut rest = widgets;
    while !rest.is_empty() {
        let (group, after) = rest.split_at_mut(group_len(rest));
        rest = after;
        let (widget, body) = group.split_first_mut().expect("not empty");
        let label = widget.label.as_str();
        let mut did = None;
        let builder = match widget.enabled {
            true => egui::UiBuilder::new(),
            false => egui::UiBuilder::new().disabled(),
        };
        let inner = ui.scope_builder(builder, |ui| match &mut widget.kind {
            WidgetKind::Button(icon) => {
                let response = match icon {
                    Some(icon) => ui.button(format!("{icon}  {label}")),
                    None => ui.button(label),
                };
                did = response.clicked().then_some(Value::Clicked);
                Some(response)
            }
            // One of several to pick from.
            WidgetKind::Item(item) => {
                let response = ui.add(egui::Button::selectable(item.picked, label));
                did = response.clicked().then_some(Value::Clicked);
                Some(response)
            }
            WidgetKind::Checkbox(checkbox) => {
                let response = ui.checkbox(&mut checkbox.on, label);
                did = response.changed().then_some(Value::Toggled(checkbox.on));
                Some(response)
            }
            WidgetKind::Collapsing(_) => {
                // The group's contents, without its `end`.
                let contents = body.len().saturating_sub(1);
                let menu = ui.menu_button(label, |ui| draw(ui, &mut body[..contents], events));
                Some(menu.response)
            }
            WidgetKind::Heading => Some(ui.heading(label)),
            WidgetKind::Text => Some(ui.label(label)),
            WidgetKind::Note => Some(ui.label(egui::RichText::new(label).small().weak())),
            WidgetKind::Dim => Some(ui.label(egui::RichText::new(label).weak())),
            WidgetKind::Warning => Some(ui.label(warning_text(ui, label))),
            WidgetKind::Separator => Some(ui.separator()),
            // `check` turned away the rest.
            _ => None,
        });
        if let (Some(response), Some(hint)) = (inner.inner, &widget.hint) {
            // A greyed-out one says why with it.
            response.on_hover_text(hint).on_disabled_hover_text(hint);
        }
        if let Some(value) = did {
            events.push(Event {
                id: widget.id.clone(),
                value,
                done: true,
                held,
            });
        }
    }
}
