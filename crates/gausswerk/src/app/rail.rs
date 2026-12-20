//! The two rails at the viewport's left edge (`docs/ux-grammar.md`, "Two
//! rails"):
//!
//! - The tools rail, at the top, holds the tools and the one-click actions
//!   (menu items with a role, [`gw_plugin_api::MenuAbout::role`], such as
//!   Crop). The active tool's button is filled; its options are in the
//!   options bar beside the rail.
//! - The commands rail, at the bottom, holds the commands: panels, then the
//!   commands with handles (tools with a main action,
//!   [`gw_plugin_api::Tool::action`], such as Align). The open command's
//!   button has an accent outline ([`command_button`]); its panel opens
//!   beside the rail.
//!
//! Both rails are two buttons wide, grouped by [`Role`] in [`Role::ALL`]'s order: a role's
//! buttons start a row, and a line divides the roles. When the viewport is
//! too short for both, the commands rail folds into one button whose
//! flyout holds the same grid ([`commands_flyout`]).

use eframe::egui::{self, RichText};
use gw_plugin_api::{Role, Tool, icons};
use gw_plugin_kit::widgets;

use super::toolbar::tool_tooltip;
use super::{GausswerkApp, panel_infos};

/// A rail button's size and its icon's, in points.
const RAIL_BUTTON: f32 = 28.0;
const RAIL_ICON: f32 = 18.0;

/// The gap between a rail's buttons, in points.
const GAP: f32 = 2.0;

/// A rail's width inside its frame: two buttons and the gap between them.
pub(super) const RAIL_WIDTH: f32 = 2.0 * RAIL_BUTTON + GAP;

/// The tools rail's caption.
const TOOLS: &str = "Tools";

/// The commands rail's caption, and the accessible name of the button it
/// folds into.
pub(super) const COMMANDS: &str = "Commands";

/// Where a button is, for the command palette's rows: its rail (the
/// commands rail for a `command`) and its role's group there.
pub(super) fn place(role: Role, command: bool) -> String {
    let rail = if command { COMMANDS } else { TOOLS };
    format!("{rail} · {}", role.label())
}

/// A tool, by index, command, by title, or one-click action (a menu item
/// with a role, [`gw_plugin_api::MenuAbout::role`]), by name.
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

/// A member's button.
struct Button {
    member: Member,
    icon: String,
    /// Its accessible name and its tooltip's first line: a tool's name and
    /// key, a command's name with "…", an action's name and key.
    label: String,
    /// The active tool, or the open command.
    active: bool,
    /// On the commands rail: outlined while open, not filled.
    command: bool,
    /// What a command or action does, for its tooltip.
    hint: Option<String>,
    /// The group it's in, named over its tooltip: so users learn which
    /// group to look in for what.
    role: Role,
}

/// The tools, as indices into `tools`, in their rails' order: by role (in
/// [`Role::ALL`]'s order), then [`gw_plugin_api::ToolAbout::order`], then
/// name.
pub(super) fn tool_order(tools: &[Box<dyn Tool>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tools.len()).collect();
    order.sort_by_cached_key(|&i| {
        let about = tools[i].about();
        let role = Role::ALL.iter().position(|&r| r == about.role);
        (role, about.order, about.name.to_owned())
    });
    order
}

impl GausswerkApp {
    /// The buttons of `role`'s tools in [`tool_order`]: those that are
    /// commands with handles (`commands`), or the others.
    fn tools_of(&mut self, role: Role, commands: bool) -> Vec<Button> {
        let with_action: Vec<bool> = (0..self.registry.tools_mut().len())
            .map(|i| self.tool_action(i).is_some())
            .collect();
        let active = self.tool.active;
        let open = self.command_panel.tool_command();
        let tools = self.registry.tools_mut();
        tool_order(tools)
            .into_iter()
            .filter(|&i| tools[i].about().role == role && with_action[i] == commands)
            .map(|i| {
                let tool = &tools[i];
                Button {
                    member: Member::Tool(i),
                    icon: tool.about().icon.to_owned(),
                    label: match tool.about().shortcut {
                        Some(key) => format!("{} ({})", tool.about().name, key.name()),
                        None => tool.about().name.to_owned(),
                    },
                    active: if commands {
                        open == Some(i)
                    } else {
                        active == Some(i)
                    },
                    command: commands,
                    hint: None,
                    role,
                }
            })
            .collect()
    }

    /// The tools rail's buttons, a group per role with any: its tools, then
    /// its actions, each by their order.
    fn tool_buttons(&mut self) -> Vec<Vec<Button>> {
        let mut groups: Vec<Vec<Button>> = Role::ALL
            .iter()
            .map(|&role| self.tools_of(role, false))
            .collect();
        let items = self.registry.menu_items_mut();
        for k in super::menus::item_order(items) {
            let item = &items[k];
            let Some(role) = item.about().role else {
                continue;
            };
            let at = Role::ALL.iter().position(|&r| r == role).unwrap_or(0);
            let key = item
                .about()
                .shortcut
                .map(|k| k.format(&egui::ModifierNames::NAMES, false));
            groups[at].push(Button {
                member: Member::Action(item.about().name.to_owned()),
                icon: item.about().icon.to_owned(),
                label: match key {
                    Some(key) => format!("{} ({key})", item.about().name),
                    None => item.about().name.to_owned(),
                },
                active: false,
                command: false,
                hint: Some(item.about().description)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                role,
            });
        }
        groups.retain(|g| !g.is_empty());
        groups
    }

    /// The commands rail's buttons, a group per role with any: its
    /// commands with handles, then those with a panel, each by their order.
    fn command_buttons(&mut self) -> Vec<Vec<Button>> {
        let with_handles: Vec<Vec<Button>> = Role::ALL
            .iter()
            .map(|&role| self.tools_of(role, true))
            .collect();
        let panels = panel_infos(&mut self.registry);
        let hints: Vec<Option<String>> = self
            .registry
            .panels_mut()
            .iter()
            .map(|p| {
                Some(p.about().description)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .collect();
        let open = self.command_panel.command();
        let order = super::column::panel_order(&panels);
        let mut groups: Vec<Vec<Button>> = Role::ALL
            .iter()
            .zip(with_handles)
            .map(|(&role, mut group)| {
                group.extend(
                    (order.iter())
                        .map(|&i| (&panels[i], &hints[i]))
                        .filter(|(p, _)| p.command() == Some(role))
                        .map(|(p, hint)| Button {
                            member: Member::Command(p.title.clone()),
                            icon: p.icon.clone(),
                            label: command_name(&p.title),
                            active: open == Some(p.title.as_str()),
                            command: true,
                            hint: hint.clone(),
                            role,
                        }),
                );
                group
            })
            .collect();
        groups.retain(|g| !g.is_empty());
        groups
    }

    /// The tools rail's caption and buttons. Returns the member picked.
    pub(super) fn tools_rail(&mut self, ui: &mut egui::Ui) -> Option<Member> {
        let groups = self.tool_buttons();
        caption(ui, TOOLS);
        grid(ui, &groups, self.registry.tools_mut())
    }

    /// The commands rail's caption and buttons, or, `folded`, the one
    /// button whose flyout holds them. Returns the member picked.
    pub(super) fn commands_rail(&mut self, ui: &mut egui::Ui, folded: bool) -> Option<Member> {
        let groups = self.command_buttons();
        let tools = self.registry.tools_mut();
        if folded {
            return commands_flyout(ui, &groups, tools);
        }
        caption(ui, COMMANDS);
        grid(ui, &groups, tools)
    }
}

/// A rail's caption, small and faint, over its buttons.
fn caption(ui: &mut egui::Ui, text: &str) {
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).small().weak());
    });
}

/// `groups` of buttons, two to a row, a line between groups. Tools'
/// tooltips come from `tools`. Returns the member picked.
fn grid(ui: &mut egui::Ui, groups: &[Vec<Button>], tools: &[Box<dyn Tool>]) -> Option<Member> {
    ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
    let mut picked = None;
    for (k, group) in groups.iter().enumerate() {
        if k > 0 {
            ui.add(group_separator());
        }
        for pair in group.chunks(2) {
            ui.horizontal(|ui| {
                for button in pair {
                    if rail_button(ui, button, tools).clicked() {
                        picked = Some(button.member.clone());
                    }
                }
            });
        }
    }
    picked
}

/// `button` as its rail shows it: a tool's filled while active, a
/// command's outlined while open. Its tooltip names its group first.
fn rail_button(ui: &mut egui::Ui, button: &Button, tools: &[Box<dyn Tool>]) -> egui::Response {
    let tooltip = |ui: &mut egui::Ui| {
        ui.label(RichText::new(button.role.label()).small().weak());
        match &button.member {
            Member::Tool(i) => tool_tooltip(ui, tools[*i].as_ref(), &button.label),
            Member::Command(_) | Member::Action(_) => {
                let hint = button.hint.as_deref().unwrap_or_default();
                widgets::help_tooltip(&button.label, hint)(ui);
            }
        }
    };
    if button.command {
        command_button(ui, button.active, &button.icon, &button.label, tooltip)
    } else {
        selectable_button(ui, button.active, &button.icon, &button.label, tooltip)
    }
}

fn flyout_shown_id() -> egui::Id {
    egui::Id::new("rail flyout shown")
}

/// Whether the folded commands rail's flyout was shown last frame: Escape
/// is then its, to close it, not the open command's or the tool's.
pub(super) fn flyout_shown(ctx: &egui::Context) -> bool {
    let last = ctx.data(|d| d.get_temp::<u64>(flyout_shown_id()));
    last.is_some_and(|f| f + 1 >= ctx.cumulative_frame_nr())
}

/// The commands rail folded into one button, for a viewport too short for
/// both rails: a click opens its flyout, the same grid to the button's
/// right. A press elsewhere, Escape or a pick closes it. Outlined while a
/// command is open, as that command's button would be. Returns the member
/// picked.
fn commands_flyout(
    ui: &mut egui::Ui,
    groups: &[Vec<Button>],
    tools: &[Box<dyn Tool>],
) -> Option<Member> {
    let open_command = groups.iter().flatten().find(|b| b.active);
    let response = command_button(
        ui,
        open_command.is_some(),
        icons::SQUARES_FOUR,
        COMMANDS,
        |ui| {
            ui.label(RichText::new(COMMANDS).strong());
            if let Some(button) = open_command {
                ui.label(format!("{} is open", button.label));
            }
        },
    );
    let id = ui.id().with("commands flyout");
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if response.clicked() {
        open = !open;
    }
    let mut picked = None;
    if open {
        let frame = ui.ctx().cumulative_frame_nr();
        ui.ctx()
            .data_mut(|d| d.insert_temp(flyout_shown_id(), frame));
        let shown = egui::Popup::from_response(&response)
            .id(id.with("popup"))
            .open(true)
            .align(egui::RectAlign::RIGHT_END)
            .align_alternatives(&[])
            .gap(6.0)
            .show(|ui| {
                ui.set_width(RAIL_WIDTH);
                grid(ui, groups, tools)
            });
        if let Some(shown) = shown {
            picked = shown.inner;
            let elsewhere = ui.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer.interact_pos().is_some_and(|p| {
                        !shown.response.rect.contains(p) && !response.rect.contains(p)
                    })
            });
            if picked.is_some() || elsewhere || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                open = false;
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(id, open));
    picked
}

/// A rail button for a command, like [`selectable_button`] but showing
/// that its command is open (`open`) by a faint accent fill inside an
/// accent outline, not the active tool's solid fill: a tool stays active
/// while a command is open, and the two must not look alike.
///
/// The outline is painted over the button, not given to it as a stroke:
/// egui sizes a button's frame by the stroke it's given and the one of the
/// state it's in, so an outlined button would shrink under the pointer and
/// move the rail, which is placed by its bottom.
fn command_button(
    ui: &mut egui::Ui,
    open: bool,
    icon: &str,
    label: &str,
    tooltip: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    if !open {
        return selectable_button(ui, false, icon, label, tooltip);
    }
    // Every theme sets its accent as the link colour.
    let accent = ui.visuals().hyperlink_color;
    let button = egui::Button::new(RichText::new(icon).size(RAIL_ICON).color(accent))
        .fill(accent.gamma_multiply(0.18))
        .min_size(egui::vec2(RAIL_BUTTON, RAIL_BUTTON));
    let response = ui.add(button);
    ui.painter().rect_stroke(
        response.rect,
        ui.visuals().widgets.inactive.corner_radius,
        egui::Stroke::new(1.5, accent.gamma_multiply(0.85)),
        egui::StrokeKind::Inside,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, response.enabled(), true, label)
    });
    response.on_hover_ui(tooltip)
}

/// A line between the rail's groups, tighter than egui's.
fn group_separator() -> egui::Separator {
    egui::Separator::default().spacing(4.0)
}

/// A rail button, filled while `selected`, with the tooltip `tooltip`
/// draws; `label` is its accessible name.
fn selectable_button(
    ui: &mut egui::Ui,
    selected: bool,
    icon: &str,
    label: &str,
    tooltip: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let button = egui::Button::selectable(selected, RichText::new(icon).size(RAIL_ICON))
        .min_size(egui::vec2(RAIL_BUTTON, RAIL_BUTTON));
    let response = ui.add(button);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Button,
            response.enabled(),
            selected,
            label,
        )
    });
    response.on_hover_ui(tooltip)
}
