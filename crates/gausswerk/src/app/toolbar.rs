//! The bars floating over the viewport (the two rails on its left edge,
//! the options bar beside the tools rail, the view bar at its top right),
//! the instructions' text and the Controls window.

use eframe::egui::{self, RichText};
use gw_core::DepthLimit;
use gw_plugin_api::{Asker, Menu, SelectionSettings, SharedOptions, icons};
use gw_plugin_kit::widgets;
use gw_render::{OrbitCamera, Projection};

use super::rail::{Member, RAIL_WIDTH};
use super::viewport_tab::{EDGE_MARGIN, show_pivoted};
use super::{GausswerkApp, menus, tool_keys};
use crate::viewport::ViewSettings;

/// Rail buttons, in points.
pub(super) const STRIP_BUTTON: f32 = 28.0;
pub(super) const STRIP_ICON: f32 = 18.0;
/// Height of the options bar's row, in points.
const BAR_HEIGHT: f32 = 24.0;

/// How to move the camera: the instructions with no tool, or one that
/// says nothing.
const CAMERA_HINT: &str = "Middle drag: orbit · Shift+middle drag: pan · \
                           Ctrl+middle drag: zoom · Middle click: focus · Right drag: fly";

impl GausswerkApp {
    /// The bars floating over the viewport `rect`: the tools rail at its
    /// top left, as tall as its buttons (scrolling when the viewport is
    /// shorter); the options bar right of it, as wide as the tool's options;
    /// the view bar at the top right; the commands rail at the bottom left,
    /// folded into one button when it doesn't fit under the tools rail.
    /// With no scene open, none: their tools, commands and settings would
    /// all wait for one, and the welcome screen says how to open it.
    pub(super) fn toolbars(&mut self, ctx: &egui::Context, rect: egui::Rect) -> Bars {
        if self.document.is_none() {
            return Bars {
                view_bar_bottom: rect.top(),
                rail_right: rect.left(),
            };
        }
        let frame = self.theme.float_frame(&ctx.global_style());
        let area = egui::Area::new(egui::Id::new("view bar"))
            .pivot(egui::Align2::RIGHT_TOP)
            .fixed_pos(rect.right_top() + egui::vec2(-EDGE_MARGIN, EDGE_MARGIN))
            .constrain_to(rect);
        let view_bar = show_pivoted(ctx, area, |ui| {
            frame
                .inner_margin(egui::Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        view_toggles(ui, &mut self.shared.view_settings, &mut self.camera);
                    });
                });
        })
        .response
        .rect;
        let (top, bottom) = (rect.top() + EDGE_MARGIN, rect.bottom() - EDGE_MARGIN);
        let margin = egui::Margin::symmetric(4, 6);
        let tools_rail = egui::Area::new(egui::Id::new("rail"))
            .fixed_pos(egui::pos2(rect.left() + EDGE_MARGIN, top))
            .constrain_to(rect)
            .show(ctx, |ui| {
                // An area offers what it had last frame: room to grow into.
                ui.set_max_height(bottom - top);
                frame.inner_margin(margin).show(ui, |ui| {
                    let picked = egui::ScrollArea::vertical()
                        .id_salt("tools rail")
                        .max_height(bottom - top - margin.sum().y)
                        .show(ui, |ui| {
                            ui.set_width(RAIL_WIDTH);
                            self.tools_rail(ui)
                        })
                        .inner;
                    self.pick(picked);
                });
            })
            .response
            .rect;
        let left = tools_rail.right() + EDGE_MARGIN;
        // None left in a window too narrow for it: the bar scrolls.
        let options_width = (view_bar.left() - left - EDGE_MARGIN).max(0.0);
        egui::Area::new(egui::Id::new("tool options"))
            .fixed_pos(egui::pos2(left, top))
            .constrain_to(rect)
            .show(ctx, |ui| {
                // An area offers what it had last frame: room to grow into.
                ui.set_max_width(options_width);
                self.options_bar(ui, frame, options_width)
            });
        // Folded when it didn't fit under the tools rail, unfolded (as last
        // measured, at first assumed to fit).
        let unfolded_id = egui::Id::new("commands rail unfolded height");
        let unfolded = ctx.data(|d| d.get_temp::<f32>(unfolded_id)).unwrap_or(0.0);
        let folded = unfolded > bottom - tools_rail.bottom() - EDGE_MARGIN;
        let area = egui::Area::new(egui::Id::new("commands rail"))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(rect.left() + EDGE_MARGIN, bottom))
            .constrain_to(rect);
        let commands_rail = show_pivoted(ctx, area, |ui| {
            frame.inner_margin(margin).show(ui, |ui| {
                if !folded {
                    ui.set_width(RAIL_WIDTH);
                }
                let picked = self.commands_rail(ui, folded);
                self.pick(picked);
            });
        })
        .response
        .rect;
        if !folded {
            ctx.data_mut(|d| d.insert_temp(unfolded_id, commands_rail.height()));
        }
        Bars {
            view_bar_bottom: view_bar.bottom(),
            rail_right: tools_rail.right().max(commands_rail.right()),
        }
    }

    /// Does what a click on a rail's button asks for.
    fn pick(&mut self, picked: Option<Member>) {
        match picked {
            Some(Member::Tool(i)) => self.set_tool(Some(i)),
            Some(Member::Command(title)) => self.show_panel(&title),
            Some(Member::Action(name)) => self.run_rail_action(&name),
            None => {}
        }
    }

    /// The active tool's options, in `frame` at most `max_width` wide: the
    /// shared ones it uses first, then its own. Nothing else: the tool is the
    /// rail's filled button, how to use it the instructions, and the view's
    /// settings are on the view bar and in View. Returns where it is, or
    /// `None` when the tool has no options (and so no bar shows).
    ///
    /// One row that scrolls sideways if it doesn't fit: wrapping would change
    /// the bar's height, and so move the rail, when the tool changes.
    fn options_bar(
        &mut self,
        ui: &mut egui::Ui,
        frame: egui::Frame,
        max_width: f32,
    ) -> Option<egui::Rect> {
        let frame = frame.inner_margin(egui::Margin::symmetric(8, 4));
        // Begun, and ended (painted) only if the tool drew anything.
        let mut prepared = frame.begin(ui);
        prepared
            .content_ui
            .set_max_width((max_width - frame.inner_margin.sum().x).max(0.0));
        egui::ScrollArea::horizontal()
            .id_salt("tool options")
            .show(&mut prepared.content_ui, |ui| {
                ui.horizontal(|ui| self.options_row(ui))
            });
        if prepared.content_ui.min_rect().width() < 1.0 {
            return None;
        }
        Some(prepared.end(ui).rect)
    }

    fn options_row(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().slider_width = 90.0;
        let Some(i) = self.active_tool.filter(|_| !self.target.editing_axes) else {
            return;
        };
        // Fits icon buttons, so the bar is as high for every tool.
        ui.set_min_height(BAR_HEIGHT);
        let has_selection = self.shared.counts.selected > 0;
        let distance = self.camera.distance;
        let (camera, busy, target) = (self.camera_focus(), self.busy(), self.transform_target());
        // Borrows `registry` only, so the settings below can be borrowed too.
        let tool = &mut self.registry.tools_mut()[i];
        let shared = tool.shared_options();
        // A line between groups, not before the first.
        let mut groups = 0;
        let mut group = |ui: &mut egui::Ui| {
            if groups > 0 {
                ui.separator();
            }
            groups += 1;
        };
        if shared.selection_mode || shared.whole_gaussian {
            group(ui);
            selection_mode_ui(ui, &mut self.shared.selection_settings, shared);
        }
        if shared.depth_limit {
            group(ui);
            depth_limit_ui(ui, &mut self.shared.selection_settings.depth, distance);
        }
        let mut auto_axes = false;
        if shared.orientation {
            group(ui);
            auto_axes =
                widgets::orientation_row(ui, &mut self.shared.transform_settings, has_selection);
        }
        if shared.soft_selection {
            group(ui);
            soft_selection_row(ui, &mut self.shared.transform_settings, distance);
        }
        // What it asks for is done with the panels' and menu items', at the
        // end of the frame. A command with handles draws its own in the
        // command panel.
        let in_panel = self.dialogs.tool_command() == Some(i);
        if let (Some(doc), Some(target)) = (&self.document, target)
            && !in_panel
        {
            let mut editor =
                self.shared
                    .context(doc, busy, target, camera, &mut self.frame_actions);
            editor.set_asker(Some(Asker::Tool(i)));
            if groups > 0 {
                separated(ui, |ui| tool.options_ui(ui, &mut editor));
            } else {
                tool.options_ui(ui, &mut editor);
            }
        }
        if auto_axes {
            self.set_local_axes(None);
        }
    }

    /// The instructions' text: how to use what's active with the mouse and
    /// keys, as it is now, its parts joined by " · " (`instruction_rows`
    /// splits them). The camera's controls while navigating or with no
    /// tool; F1 lists all of them.
    /// The instructions' heading: the active tool's name, or what the
    /// mouse does in its place.
    pub(super) fn instruction_heading(&mut self) -> String {
        if self.walk.navigating {
            let mode = if self.walk.enabled { "Walk" } else { "Fly" };
            mode.to_owned()
        } else if self.target.editing_axes {
            "Local axes".to_owned()
        } else {
            self.active_tool.map_or_else(
                || "Camera".to_owned(),
                |i| self.registry.tools_mut()[i].name().to_owned(),
            )
        }
    }

    /// The instructions' text under the heading: the parts of the active
    /// tool's hint and keys (or the camera's), joined by " · ", then F1.
    pub(super) fn instruction(&mut self, ctx: &egui::Context) -> String {
        let usage = if self.walk.navigating {
            self.navigation_instruction()
        } else if self.target.editing_axes {
            "Drag: turn the axes · Ctrl: snap to 15° · Esc: done".into()
        } else {
            self.active_tool
                .map(|i| tool_keys::usage(ctx, self.registry.tools_mut()[i].as_ref()).join(" · "))
                .filter(|usage| !usage.is_empty())
                .unwrap_or_else(|| CAMERA_HINT.into())
        };
        format!("{usage} · F1: all controls")
    }

    /// Every key a tool can claim that means something else otherwise, and
    /// what: the app's own, the menu items' and the tools' letters.
    fn shortcuts_a_tool_may_take(&mut self) -> Vec<(egui::KeyboardShortcut, String)> {
        let mut keys = tool_keys::app_keys();
        for item in self.registry.menu_items_mut() {
            let shortcuts = menus::item_shortcut(item.as_ref())
                .into_iter()
                .chain(item.alt_shortcuts().iter().copied());
            keys.extend(shortcuts.map(|s| (s, item.name().to_owned())));
        }
        for tool in self.registry.tools_mut() {
            if let Some(key) = tool.shortcut() {
                let shortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, key);
                keys.push((shortcut, format!("picking {}", tool.name())));
            }
        }
        keys
    }

    /// The Controls window's id, new each time it opens.
    pub(super) fn controls_window_id(&self) -> egui::Id {
        egui::Id::new(("Controls", self.windows.controls_opened))
    }

    /// Every mouse and key control, in a window (Help → Controls, F1).
    pub(super) fn controls_window(&mut self, ctx: &egui::Context) {
        let tools: Vec<(String, String)> = self
            .registry
            .tools_mut()
            .iter()
            .map(|t| {
                let key = t
                    .shortcut()
                    .map(|k| k.name().to_owned())
                    .unwrap_or_default();
                (key, t.name().to_owned())
            })
            .collect();
        let active = self.active_tool.map(|i| {
            let tool = &self.registry.tools_mut()[i];
            (tool.name().to_owned(), tool.keys())
        });
        let active = active.map(|(name, keys)| {
            let app = self.shortcuts_a_tool_may_take();
            (name, tool_keys::rows(ctx, &keys, &app))
        });
        let (view_keys, commands): (Vec<_>, Vec<_>) = self
            .menu_shortcut_rows(ctx)
            .into_iter()
            .partition(|(menu, ..)| *menu == Menu::View);
        let [view_keys, commands] = [view_keys, commands]
            .map(|rows| rows.into_iter().map(|(_, k, n)| (k, n)).collect::<Vec<_>>());
        let camera: Vec<(&str, &str)> = CAMERA_CONTROLS
            .iter()
            .copied()
            // The View menu items' shortcuts (framing, standard views).
            .chain(view_keys.iter().map(|(k, n)| (k.as_str(), n.as_str())))
            .collect();
        let mut tool_rows = vec![(
            "Esc",
            "Cancel the drag, then the tool's edit (the tool stays active)",
        )];
        tool_rows.extend(tools.iter().map(|(k, n)| (k.as_str(), n.as_str())));
        tool_rows.push((
            "Q again / Shift+Q",
            "Next / previous selection tool (tools sharing a key take turns)",
        ));
        tool_rows.push(("D (hold)", "Edit the selection's local axes"));
        let active = active
            .as_ref()
            .filter(|(_, rows)| !rows.is_empty())
            .map(|(name, rows)| {
                let rows: Vec<_> = rows.iter().map(|(k, a)| (k.as_str(), a.as_str())).collect();
                (format!("{name} (the active tool)"), rows)
            });
        let mut editing = vec![
            ("Ctrl+Z / Ctrl+Y", "Undo / redo"),
            ("Right click", "Edit menu, and Frame Selection"),
            (
                "Shift / Ctrl",
                "While selecting: add / subtract (both: intersect)",
            ),
            (
                "Click (Box, Lasso)",
                "Select the splat seen there; again: the one behind",
            ),
            ("Ctrl+S / Ctrl+Shift+S", "Save project / save as"),
            (
                "Ctrl+K / Ctrl+Shift+P",
                "Find any command, tool or panel by name",
            ),
            ("Ctrl+Space", "Hide the panels, or show them again"),
        ];
        // The other menu items' shortcuts (clipboard, selection, plugins').
        editing.extend(commands.iter().map(|(k, n)| (k.as_str(), n.as_str())));
        // Centered when it opens, with room around it: taller than that, it
        // scrolls. Side by side when there's room, the sections fit more often.
        let room = ctx.content_rect().shrink(CONTROLS_MARGIN);
        // (egui's windows keep where they were, also through `current_pos`
        // while their title bar is the handle to drag them by.)
        if self.windows.controls && !self.windows.controls_shown {
            self.windows.controls_opened += 1;
        }
        self.windows.controls_shown = self.windows.controls;
        let two_columns = room.width() >= 2.0 * CONTROLS_COLUMN + 24.0;
        let window = egui::Window::new("Controls")
            .id(self.controls_window_id())
            .open(&mut self.windows.controls)
            // As large as its content, which scrolls past the room.
            .auto_sized()
            .collapsible(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(room.center())
            .constrain_to(room);
        window.show(ctx, |ui| {
            let section = |ui: &mut egui::Ui, name: &str, rows: &[(&str, &str)]| {
                ui.label(RichText::new(name).strong());
                egui::Grid::new(name)
                    .num_columns(2)
                    .spacing([16.0, 2.0])
                    .show(ui, |ui| {
                        for (keys, action) in rows {
                            ui.label(RichText::new(*keys).monospace());
                            ui.label(*action);
                            ui.end_row();
                        }
                    });
                ui.add_space(6.0);
            };
            let first = |ui: &mut egui::Ui| {
                section(ui, "Camera", &camera);
                section(ui, "Tools", &tool_rows);
            };
            let second = |ui: &mut egui::Ui| {
                if let Some((name, rows)) = &active {
                    section(ui, name, rows);
                }
                section(ui, "Editing", &editing);
            };
            // The window's title bar and margins.
            let chrome = 2.0 * ui.spacing().interact_size.y + 16.0;
            egui::ScrollArea::vertical()
                .max_height(room.height() - chrome)
                .show(ui, |ui| {
                    if two_columns {
                        ui.horizontal_top(|ui| {
                            ui.vertical(first);
                            ui.add_space(24.0);
                            ui.vertical(second);
                        });
                    } else {
                        // Wide enough for the longest line, so nothing gets cut off.
                        ui.set_min_width(CONTROLS_COLUMN);
                        first(ui);
                        second(ui);
                    }
                });
        });
    }
}

/// Where the bars over the viewport are this frame.
pub(super) struct Bars {
    /// The view bar's bottom: the view cube goes under it.
    pub(super) view_bar_bottom: f32,
    /// The rails' right edge: what's at the viewport's lower left (the
    /// command panel) goes right of it.
    pub(super) rail_right: f32,
}

/// The view bar's toggles: the splat rings and Mip-Splatting filter, the
/// overlays, then the projection. The View menu has them all too.
fn view_toggles(ui: &mut egui::Ui, view: &mut ViewSettings, camera: &mut OrbitCamera) {
    let toggle = |ui: &mut egui::Ui, on: &mut bool, icon, label, help| {
        if widgets::icon_toggle_help(ui, *on, icon, label, help).clicked() {
            *on ^= true;
        }
    };
    toggle(
        ui,
        &mut view.rings,
        icons::CIRCLES_THREE,
        "Splat rings (O)",
        ViewSettings::RINGS_HELP,
    );
    toggle(
        ui,
        &mut view.mip_filter,
        icons::WAVE_SINE,
        "Mip-Splatting filter (M)",
        ViewSettings::MIP_FILTER_HELP,
    );
    ui.separator();
    toggle(
        ui,
        &mut view.view_cube,
        icons::CUBE_FOCUS,
        "View cube",
        "Click a face to look from that side; drag to orbit.",
    );
    toggle(
        ui,
        &mut view.origin_axes,
        icons::VECTOR_THREE,
        "Origin axes",
        "The world X, Y and Z axes at the origin.",
    );
    toggle(
        ui,
        &mut view.grid,
        icons::GRID_FOUR,
        "Grid",
        "Lines on the ground plane, with the horizontal axes in color.",
    );
    ui.separator();
    let ortho = camera.projection == Projection::Orthographic;
    if widgets::icon_toggle_help(
        ui,
        ortho,
        icons::PERSPECTIVE,
        "Orthographic (5)",
        "Off: perspective.",
    )
    .clicked()
    {
        camera.toggle_projection();
    }
}

/// The camera's controls, before the View menu's keys.
const CAMERA_CONTROLS: &[(&str, &str)] = &[
    ("Middle drag", "Orbit, whatever tool is active"),
    ("Shift + middle drag", "Pan"),
    ("Ctrl + middle drag", "Zoom"),
    ("Middle click", "Focus on the point under the cursor"),
    (
        "Alt + left",
        "Same as the middle button (mice without one, laptops)",
    ),
    (
        "Right drag",
        "Fly: WASD and Q/E move, Shift/Ctrl change speed, wheel = speed",
    ),
    (
        "Tab while flying",
        "Walk: Space jump, Ctrl crouch, E take off, wheel = size",
    ),
    (
        "Wheel",
        "Zoom (towards the cursor with Zoom to the cursor, View menu)",
    ),
    (
        "View cube",
        "Click a face: look from that side; drag: orbit",
    ),
];

/// The room the Controls window leaves around it, at least.
const CONTROLS_MARGIN: f32 = 48.0;

/// The width of a column of the Controls window: its longest line's.
const CONTROLS_COLUMN: f32 = 640.0;

/// A line between the rail's groups, tighter than egui's.
pub(super) fn strip_separator() -> egui::Separator {
    egui::Separator::default().spacing(4.0)
}

/// A tool strip button with the tooltip `tooltip` draws; `label` is its
/// accessible name.
pub(super) fn strip_button_with(
    ui: &mut egui::Ui,
    selected: bool,
    icon: &str,
    label: &str,
    tooltip: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let button = egui::Button::selectable(selected, RichText::new(icon).size(STRIP_ICON))
        .min_size(egui::vec2(STRIP_BUTTON, STRIP_BUTTON));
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

/// A tool's tooltip: its name and key (`label`), what it does and how to
/// use it.
pub(super) fn tool_tooltip(ui: &mut egui::Ui, tool: &dyn gw_plugin_api::Tool, label: &str) {
    widgets::help_tooltip(label, tool.description().unwrap_or_default())(ui);
    let usage = tool_keys::usage(ui.ctx(), tool);
    if !usage.is_empty() {
        let lines = usage.join(" · ").replace(" · ", "\n");
        ui.label(RichText::new(lines).weak().small());
    }
}

/// Runs `add_contents` after a separator, drawn only if it added anything
/// (so tools without options leave no dangling line).
fn separated(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let slot = ui.painter().add(egui::Shape::Noop);
    let gap = ui.spacing().item_spacing.x;
    let row = ui.cursor();
    ui.add_space(gap);
    let before = ui.min_rect();
    add_contents(ui);
    if ui.min_rect() != before {
        let x = row.left() + gap / 2.0;
        let height = ui.spacing().interact_size.y;
        let y = egui::Rangef::new(row.top(), row.top() + height);
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter().set(slot, egui::Shape::vline(x, y, stroke));
    }
}

/// Set / Add / Subtract / Intersect, and "Whole Gaussian" for tools
/// selecting with shapes.
/// The selection mode and "Whole Gaussian", as far as `shared` has them.
fn selection_mode_ui(ui: &mut egui::Ui, settings: &mut SelectionSettings, shared: SharedOptions) {
    if shared.selection_mode {
        widgets::selection_mode(ui, &mut settings.mode, true);
    }
    if shared.whole_gaussian
        && widgets::icon_toggle_help(
            ui,
            settings.whole_gaussian,
            icons::CIRCLE_HALF,
            "Whole Gaussian",
            "Select every splat (and mesh face) the shape touches, not only those whose \
             center is inside.",
        )
        .clicked()
    {
        settings.whole_gaussian ^= true;
    }
}

/// The selection depth limit: Off / Surface / Range and their settings.
/// `distance` is the camera's distance to its target, for a default range.
fn depth_limit_ui(ui: &mut egui::Ui, depth: &mut DepthLimit, distance: f32) {
    ui.label("Depth");
    let options = [
        DepthLimit::Off,
        DepthLimit::SURFACE,
        DepthLimit::Range {
            near: 0.0,
            far: distance,
        },
    ];
    for option in options {
        let current = depth.label() == option.label();
        let hover = match option {
            DepthLimit::Off => "Select through the whole depth.",
            DepthLimit::Surface { .. } => {
                "Only select what's on or in front of the surface you see, not what's \
                 behind it. The brush becomes a ball rolling over the surface."
            }
            DepthLimit::Range { .. } => "Only select splats within a distance range.",
        };
        if ui
            .selectable_label(current, option.label())
            .on_hover_text(hover)
            .clicked()
            && !current
        {
            *depth = option;
        }
    }
    match depth {
        DepthLimit::Off => {}
        DepthLimit::Surface { tolerance } => {
            ui.add(
                egui::DragValue::new(tolerance)
                    .range(0.0..=0.5)
                    .speed(0.002)
                    .prefix("Reach ")
                    .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
                    .custom_parser(|s| {
                        s.trim_end_matches(['%', ' '])
                            .parse::<f64>()
                            .ok()
                            .map(|v| v / 100.0)
                    }),
            )
            .on_hover_text(
                "How far behind the surface splats still count, as a share of its \
                 distance from the camera.",
            );
        }
        DepthLimit::Range { near, far } => {
            let speed = (distance * 0.005).max(1e-4);
            ui.label("From");
            ui.add(egui::DragValue::new(near).speed(speed).range(0.0..=*far));
            ui.label("to");
            ui.add(
                egui::DragValue::new(far)
                    .speed(speed)
                    .range(*near..=f32::MAX),
            );
            if ui
                .small_button("To target")
                .on_hover_text("End the range at the camera's orbit target.")
                .clicked()
            {
                *far = distance.max(*near);
            }
        }
    }
}

/// The soft selection toggle and radius (`TransformSettings::soft`), for
/// tools whose `Tool::shared_options` have `soft_selection`. `scale` is a
/// length typical of the scene in view (such as the camera's distance), for
/// how fast dragging the radius changes it.
fn soft_selection_row(
    ui: &mut egui::Ui,
    settings: &mut gw_plugin_api::TransformSettings,
    scale: f32,
) {
    ui.horizontal(|ui| {
        ui.toggle_value(&mut settings.soft, "Soft").on_hover_text(
            "Soft selection: moving, turning or scaling the selection also moves the \
                 splats and mesh vertices near it, less the farther they are, so it stays \
                 joined to what's around it.",
        );
        ui.add_enabled(
            settings.soft,
            egui::DragValue::new(&mut settings.soft_radius)
                .speed(scale.max(1e-3) * 0.005)
                .range(1e-4..=f32::MAX)
                .max_decimals(3)
                .prefix("Radius "),
        )
        .on_hover_text("How far it reaches from the selection, in scene units. [ and ] change it.");
    });
}
