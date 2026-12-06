//! The rail, the column of buttons left of the viewport: a button per
//! [`Role`] that has members, under it the view's buttons. A role's button
//! shows one of its members, tools and commands together, and does what it
//! shows: a click activates the tool or opens the command. Its flyout lists
//! all of them, commands ending in "…": opened by the mark in the button's
//! corner, a right-click or holding the button.
//!
//! The member shown is the one used last ([`Rail::current`], kept between
//! sessions; at first the role's first tool as registered, or its first
//! command if it has none), unless that's a command that isn't open while
//! one of the role's tools is active: then that tool. So the active tool
//! shows once a command of its role closes, and a tool picked by its key
//! shows even while a command of its role is open.
//!
//! Commands can also be pinned to the rail, by the pin at the end of their
//! row in a flyout or the command palette ([`pin_toggle`]): each gets a
//! button of its own under the roles', which unpins by the badge in its
//! corner ([`unpin_badge`]). Pinning changes how fast a command is reached,
//! not where it's listed.

use std::collections::BTreeMap;

use eframe::egui::{self, RichText};
use gw_plugin_api::{Role, Tool, icons};

use super::column::PanelInfo;
use super::toolbar::{STRIP_BUTTON, STRIP_ICON, strip_button_with, tool_tooltip};
use super::{GausswerkApp, panel_infos};

/// How long a role's button is held to open its flyout, in seconds.
const FLYOUT_HOLD: f64 = 0.35;
/// The side of the mark in a button's corner that opens its flyout.
const FLYOUT_MARK: f32 = 5.0;
/// Where a flyout row's name starts, after the icon.
const FLYOUT_NAME_X: f32 = 32.0;

/// The rail's state, kept between sessions.
#[derive(Default)]
pub(super) struct Rail {
    /// Each role's member used last, by the role's label: a tool's name, or
    /// a command's title and "…" ([`command_name`]). One whose plugin isn't
    /// loaded stays for when it's back.
    pub current: BTreeMap<String, String>,
    /// The titles of the commands pinned to the rail, in pin order. A pin
    /// whose command isn't loaded stays, unshown, for when it's back.
    pub pinned: Vec<String>,
}

impl Rail {
    fn is_pinned(&self, title: &str) -> bool {
        self.pinned.iter().any(|p| p == title)
    }

    fn toggle_pin(&mut self, title: &str) {
        if self.is_pinned(title) {
            self.pinned.retain(|p| p != title);
        } else {
            self.pinned.push(title.to_owned());
        }
    }

    /// Notes `name` (a tool's, or [`command_name`]) as `role`'s member
    /// used last.
    pub fn used(&mut self, role: Role, name: String) {
        self.current.insert(role.label().to_owned(), name);
    }
}

/// A role's tool, by index, command, by title, or one-click action (a
/// menu item with a role, [`gw_plugin_api::MenuItem::role`]), by name.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Member {
    Tool(usize),
    Command(String),
    Action(String),
}

/// How a command is named in lists: with an ellipsis, as it asks for
/// settings before it runs.
pub(super) fn command_name(title: &str) -> String {
    format!("{title}…")
}

/// The accessible name of the mark that opens `role`'s flyout.
pub(super) fn flyout_label(role: Role) -> String {
    format!("{}: show all", role.label())
}

/// A member as its role's button and flyout row show it.
#[derive(Clone)]
struct Row {
    icon: String,
    /// Its name in lists: a tool's, or a command's with "…".
    name: String,
    /// A tool's key, shown at the row's end.
    key: Option<String>,
    /// The active tool, or the open command.
    active: bool,
    /// A command's [`gw_plugin_api::Panel::hint`].
    hint: Option<String>,
    /// A command's title, for its pin.
    pin: Option<String>,
}

impl Row {
    /// Its accessible name, and its tooltip's first line: the name, with
    /// the key if it has one.
    fn label(&self) -> String {
        match &self.key {
            Some(key) => format!("{} ({key})", self.name),
            None => self.name.clone(),
        }
    }
}

impl GausswerkApp {
    /// The members of `role`: its tools as registered, then its actions,
    /// then its commands.
    fn role_members(&mut self, role: Role, panels: &[PanelInfo]) -> Vec<Member> {
        let tools = self.registry.tools_mut();
        let mut members: Vec<Member> = (0..tools.len())
            .filter(|&i| tools[i].role() == role)
            .map(Member::Tool)
            .collect();
        members.extend(
            self.registry
                .menu_items_mut()
                .iter()
                .filter(|item| item.role() == Some(role))
                .map(|item| Member::Action(item.name().to_owned())),
        );
        members.extend(
            panels
                .iter()
                .filter(|p| p.dialog && p.role == role)
                .map(|p| Member::Command(p.title.clone())),
        );
        members
    }

    /// The member `role`'s button shows, of its `members` (not empty).
    fn shown_member(&mut self, role: Role, members: &[Member]) -> Member {
        let tools = self.registry.tools_mut();
        let name = |m: &Member| match m {
            Member::Tool(i) => tools[*i].name().to_owned(),
            Member::Command(title) => command_name(title),
            Member::Action(name) => name.clone(),
        };
        let last = self
            .rail
            .current
            .get(role.label())
            .and_then(|used| members.iter().find(|m| name(m) == *used))
            .unwrap_or(&members[0])
            .clone();
        let open = matches!(
            (&last, self.dialogs.command()),
            (Member::Command(title), Some(open)) if title == open
        );
        match self.active_tool {
            Some(active) if !open && members.contains(&Member::Tool(active)) => {
                Member::Tool(active)
            }
            _ => last,
        }
    }

    /// Notes that the command `title` was opened, as its role's member used
    /// last.
    pub(super) fn note_command(&mut self, panels: &[PanelInfo], title: &str) {
        if let Some(panel) = panels.iter().find(|p| p.dialog && p.title == title) {
            self.rail.used(panel.role, command_name(title));
        }
    }

    /// A button per role with members, in [`Role::ALL`]'s order. Returns
    /// the member picked, if any.
    pub(super) fn role_buttons(&mut self, ui: &mut egui::Ui) -> Option<Member> {
        let panels = panel_infos(&mut self.registry);
        let hints: Vec<Option<String>> = self
            .registry
            .panels_mut()
            .iter()
            .map(|p| p.hint().map(str::to_owned))
            .collect();
        let open = self.dialogs.command().map(str::to_owned);
        let mut picked = None;
        for role in Role::ALL {
            let members = self.role_members(role, &panels);
            if members.is_empty() {
                continue;
            }
            let shown = self.shown_member(role, &members);
            let actions: Vec<Row> = self
                .registry
                .menu_items_mut()
                .iter()
                .filter(|item| item.role() == Some(role))
                .map(|item| Row {
                    icon: item.icon().to_owned(),
                    name: item.name().to_owned(),
                    key: item
                        .shortcut()
                        .map(|k| k.format(&egui::ModifierNames::NAMES, false)),
                    active: false,
                    hint: item.hint().map(str::to_owned),
                    pin: None,
                })
                .collect();
            let tools = self.registry.tools_mut();
            let rows: Vec<Row> = members
                .iter()
                .map(|m| match m {
                    Member::Tool(i) => {
                        let tool = &tools[*i];
                        Row {
                            icon: tool.icon().to_owned(),
                            name: tool.name().to_owned(),
                            key: tool.shortcut().map(|k| k.name().to_owned()),
                            active: self.active_tool == Some(*i),
                            hint: None,
                            pin: None,
                        }
                    }
                    Member::Action(name) => actions
                        .iter()
                        .find(|row| row.name == *name)
                        .cloned()
                        .expect("an action of the role"),
                    Member::Command(title) => {
                        let at = panels.iter().position(|p| p.title == *title);
                        Row {
                            icon: at.map_or_else(String::new, |i| panels[i].icon.clone()),
                            name: command_name(title),
                            key: None,
                            active: open.as_ref() == Some(title),
                            hint: at.and_then(|i| hints[i].clone()),
                            pin: Some(title.clone()),
                        }
                    }
                })
                .collect();
            let at = members.iter().position(|m| *m == shown).unwrap_or(0);
            let tool = match shown {
                Member::Tool(i) => Some(tools[i].as_ref()),
                Member::Command(_) | Member::Action(_) => None,
            };
            if let Some(row) = role_button(ui, role, &rows, at, tool, &mut self.rail) {
                picked = Some(members[row].clone());
            }
        }
        // The pinned ones whose commands are there.
        let pinned: Vec<&PanelInfo> = self
            .rail
            .pinned
            .iter()
            .filter_map(|title| panels.iter().find(|p| p.dialog && p.title == *title))
            .collect();
        if !pinned.is_empty() {
            ui.add(super::toolbar::strip_separator());
        }
        for panel in pinned {
            let name = command_name(&panel.title);
            let active = open.as_ref() == Some(&panel.title);
            let response = command_button(ui, active, &panel.icon, &name, |ui| {
                ui.label(&name);
            });
            if response.clicked() {
                picked = Some(Member::Command(panel.title.clone()));
            }
            unpin_badge(ui, response.rect, &mut self.rail, &panel.title);
        }
        picked
    }
}

/// `role`'s button, showing `rows[shown]` (`tool` if it's a tool), with
/// its flyout of all `rows`. Returns the row picked, if any.
fn role_button(
    ui: &mut egui::Ui,
    role: Role,
    rows: &[Row],
    shown: usize,
    tool: Option<&dyn Tool>,
    rail: &mut Rail,
) -> Option<usize> {
    let row = &rows[shown];
    let label = row.label();
    let others: Vec<&str> = (0..rows.len())
        .filter(|&i| i != shown)
        .map(|i| rows[i].name.as_str())
        .collect();
    let tooltip = |ui: &mut egui::Ui| {
        match tool {
            Some(tool) => tool_tooltip(ui, tool, &label),
            None => {
                ui.set_max_width(280.0);
                ui.label(RichText::new(&label).strong());
                if let Some(hint) = &row.hint {
                    ui.label(hint);
                }
            }
        }
        let more = if others.is_empty() {
            role.label().to_owned()
        } else {
            format!("{}: right-click for {}", role.label(), others.join(", "))
        };
        ui.label(RichText::new(more).weak().small());
    };
    let response = if tool.is_some() {
        strip_button_with(ui, row.active, &row.icon, &label, tooltip)
    } else {
        command_button(ui, row.active, &row.icon, &label, tooltip)
    };

    let id = ui.id().with(("rail flyout", role.label()));
    let held_id = id.with("held");
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    // Opened by holding the button: the release that follows is no click.
    let held = ui.data(|d| d.get_temp::<bool>(held_id)).unwrap_or(false);
    let mut picked = None;
    if others.is_empty() {
        open = false;
    } else {
        let mark = flyout_mark(ui, response.rect, row.active, role);
        if mark.clicked() || response.secondary_clicked() {
            open = !open;
        }
        if response.is_pointer_button_down_on() {
            let pressed_for = ui.input(|i| {
                i.pointer
                    .press_start_time()
                    .map_or(0.0, |start| i.time - start)
            });
            if !held && pressed_for >= FLYOUT_HOLD {
                open = true;
                ui.data_mut(|d| d.insert_temp(held_id, true));
            }
            // Wakes the app up when the hold is long enough.
            ui.ctx().request_repaint();
        } else if held {
            ui.data_mut(|d| d.remove::<bool>(held_id));
        }
    }
    if response.clicked() && !held {
        picked = Some(shown);
        open = false;
    }
    if let Some(row) = flyout(ui, &response, &mut open, rows, rail) {
        picked = Some(row);
    }
    ui.data_mut(|d| d.insert_temp(id, open));
    picked
}

/// The mark in the corner of the rail button at `rect` that opens its
/// role's flyout: drawn as a small triangle, a click target a little larger.
fn flyout_mark(ui: &mut egui::Ui, rect: egui::Rect, selected: bool, role: Role) -> egui::Response {
    let corner = rect.right_bottom() - egui::vec2(2.0, 2.0);
    let target = egui::Rect::from_min_max(corner - egui::vec2(10.0, 10.0), rect.right_bottom());
    // Added after the button, so it's on top: a click on it isn't the
    // button's.
    let response = ui.interact(
        target,
        ui.id().with(("flyout mark", role.label())),
        egui::Sense::click(),
    );
    let label = flyout_label(role);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    let color = if selected {
        ui.visuals().selection.stroke.color
    } else if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            corner,
            corner - egui::vec2(FLYOUT_MARK, 0.0),
            corner - egui::vec2(0.0, FLYOUT_MARK),
        ],
        color,
        egui::Stroke::NONE,
    ));
    response
}

fn flyout_shown_id() -> egui::Id {
    egui::Id::new("rail flyout shown")
}

/// Whether a rail flyout was shown last frame: Escape is then its, to close
/// it, not the open command's or the tool's.
pub(super) fn flyout_shown(ctx: &egui::Context) -> bool {
    let last = ctx.data(|d| d.get_temp::<u64>(flyout_shown_id()));
    last.is_some_and(|f| f + 1 >= ctx.cumulative_frame_nr())
}

/// The flyout of the rail button `button` while `open`: `rows` to the
/// right of the rail, a command's with its pin at the end. A press anywhere
/// else or Escape closes it, as does a click on a row (not its pin).
/// Returns the row clicked.
fn flyout(
    ui: &mut egui::Ui,
    button: &egui::Response,
    open: &mut bool,
    rows: &[Row],
    rail: &mut Rail,
) -> Option<usize> {
    if !*open {
        return None;
    }
    let frame = ui.ctx().cumulative_frame_nr();
    ui.ctx()
        .data_mut(|d| d.insert_temp(flyout_shown_id(), frame));
    let shown = egui::Popup::from_response(button)
        .id(button.id.with("flyout"))
        .open(true)
        .align(egui::RectAlign::RIGHT_START)
        .align_alternatives(&[])
        .gap(6.0)
        .layout(egui::Layout::top_down(egui::Align::Min))
        .show(|ui| {
            let font = egui::TextStyle::Body.resolve(ui.style());
            let widest = rows
                .iter()
                .map(|row| {
                    ui.painter()
                        .layout_no_wrap(row.name.clone(), font.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                })
                .fold(0.0, f32::max);
            // Icon, name, then the key in a column of its own, then the pin.
            let reserve = if rows.iter().any(|r| r.pin.is_some()) {
                PIN_WIDTH
            } else {
                0.0
            };
            ui.set_width(widest + FLYOUT_NAME_X + 44.0 + reserve);
            rows.iter()
                .map(|row| {
                    let response = flyout_row(ui, row, reserve);
                    if let Some(title) = &row.pin {
                        pin_toggle(ui, response.rect, rail, title);
                    }
                    response
                })
                .collect::<Vec<_>>()
        })?;
    let mut picked = None;
    for (i, row) in shown.inner.iter().enumerate() {
        if row.clicked() {
            picked = Some(i);
            *open = false;
        }
    }
    // A press anywhere else closes it.
    let elsewhere = ui.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !shown.response.rect.contains(p) && !button.rect.contains(p))
    });
    if elsewhere || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
    }
    picked
}

/// A row of a rail button's flyout: its icon, name and key, with `reserve`
/// left free at its right end (for a pin).
fn flyout_row(ui: &mut egui::Ui, row: &Row, reserve: f32) -> egui::Response {
    let height = 26.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let label = row.label();
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, row.active, &label)
    });
    let visuals = ui.visuals();
    if row.active || response.hovered() {
        let fill = if row.active {
            visuals.selection.bg_fill
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let text = if row.active {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    let y = rect.center().y;
    let painter = ui.painter();
    painter.text(
        egui::pos2(rect.left() + 6.0, y),
        egui::Align2::LEFT_CENTER,
        &row.icon,
        egui::FontId::proportional(STRIP_ICON - 2.0),
        text,
    );
    painter.text(
        egui::pos2(rect.left() + FLYOUT_NAME_X, y),
        egui::Align2::LEFT_CENTER,
        &row.name,
        egui::TextStyle::Body.resolve(ui.style()),
        text,
    );
    if let Some(key) = &row.key {
        painter.text(
            egui::pos2(rect.right() - 8.0 - reserve, y),
            egui::Align2::RIGHT_CENTER,
            key,
            egui::TextStyle::Body.resolve(ui.style()),
            visuals.weak_text_color(),
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A rail button for a command, like [`strip_button_with`] but showing
/// that its command is open (`open`) by a faint accent fill inside an
/// accent outline, not the active tool's solid fill: a tool stays active
/// while a command is open, and the two must not look alike.
fn command_button(
    ui: &mut egui::Ui,
    open: bool,
    icon: &str,
    label: &str,
    tooltip: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    if !open {
        return strip_button_with(ui, false, icon, label, tooltip);
    }
    // Every theme sets its accent as the link colour.
    let accent = ui.visuals().hyperlink_color;
    let button = egui::Button::new(RichText::new(icon).size(STRIP_ICON).color(accent))
        .fill(accent.gamma_multiply(0.18))
        .stroke(egui::Stroke::new(1.5, accent.gamma_multiply(0.85)))
        .min_size(egui::vec2(STRIP_BUTTON, STRIP_BUTTON));
    let response = ui.add(button);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, response.enabled(), true, label)
    });
    response.on_hover_ui(tooltip)
}

/// The width a row keeps free at its right end for [`pin_toggle`].
pub(super) const PIN_WIDTH: f32 = 26.0;

/// The pin at the right end of the row `row` of the command `title`, in a
/// rail flyout or the command palette: a click pins the command to the rail
/// or unpins it, and leaves the list open. Shown while the pointer is on the
/// row, and always while pinned, so a list shows what's on the rail. Added
/// after the row, so it's on top of it: a click on it isn't the row's.
pub(super) fn pin_toggle(ui: &mut egui::Ui, row: egui::Rect, rail: &mut Rail, title: &str) {
    let pinned = rail.is_pinned(title);
    if !pinned && !ui.rect_contains_pointer(row) {
        return;
    }
    let rect = egui::Rect::from_min_max(egui::pos2(row.right() - PIN_WIDTH, row.top()), row.max);
    let response = ui.interact(rect, ui.id().with(("pin", title)), egui::Sense::click());
    let label = if pinned {
        format!("Unpin {title} from the rail")
    } else {
        format!("Pin {title} to the rail")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    let visuals = ui.visuals();
    let color = if response.hovered() {
        visuals.strong_text_color()
    } else if pinned {
        visuals.hyperlink_color
    } else {
        visuals.weak_text_color()
    };
    if response.hovered() {
        let back = egui::Rect::from_center_size(rect.center(), egui::vec2(22.0, 22.0));
        ui.painter()
            .rect_filled(back, 4.0, visuals.widgets.hovered.weak_bg_fill);
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icons::PUSH_PIN,
        egui::FontId::proportional(14.0),
        color,
    );
    if response.on_hover_text(label).clicked() {
        rail.toggle_pin(title);
    }
}

/// The unpin badge on the top right corner of the pinned command `title`'s
/// button `button`, shown while the pointer is on the button: a click
/// unpins it where it is. A crossed-out pin, as a click there takes the pin
/// away.
///
/// The badge is an `Area` of its own, a layer above the rail: a widget in
/// the rail's `Ui` is clipped to the rail, painting and clicks alike, so it
/// couldn't reach past the button's right edge, and the viewport, drawn
/// after the rail, would cover what reached past it.
fn unpin_badge(ui: &mut egui::Ui, button: egui::Rect, rail: &mut Rail, title: &str) {
    // Centred near the corner, so most of it is outside the button, over
    // the gap above it and the rail's edge, and little of the icon is
    // covered.
    const SIZE: f32 = 20.0;
    let rect = egui::Rect::from_center_size(
        button.right_top() + egui::vec2(-2.0, 2.0),
        egui::vec2(SIZE, SIZE),
    );
    let id = ui.id().with(("unpin", title));
    let layer = egui::LayerId::new(egui::Order::Foreground, id);
    // Shown while the pointer is on the button or the badge, unless
    // something else (a popup, a flyout) is over them there. Not
    // `rect_contains_pointer`, which would be false over the badge, on a
    // layer of its own, and so hide it as the pointer reaches it.
    let ctx = ui.ctx().clone();
    let shown = ctx.pointer_hover_pos().is_some_and(|pos| {
        (button.contains(pos) || rect.contains(pos))
            && ctx
                .layer_id_at(pos)
                .is_none_or(|top| top == ui.layer_id() || top == layer)
    });
    if !shown {
        return;
    }
    let label = format!("Unpin {title} from the rail");
    let clicked = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(&ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(rect.size(), egui::Sense::click());
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
            let visuals = ui.visuals();
            let (fill, color) = if response.hovered() {
                (
                    visuals.widgets.hovered.weak_bg_fill,
                    visuals.strong_text_color(),
                )
            } else {
                (visuals.window_fill, visuals.hyperlink_color)
            };
            ui.painter().circle(
                rect.center(),
                SIZE / 2.0,
                fill,
                egui::Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                icons::PUSH_PIN_SLASH,
                egui::FontId::proportional(13.0),
                color,
            );
            response.on_hover_text(&label).clicked()
        })
        .inner;
    if clicked {
        rail.toggle_pin(title);
    }
}
