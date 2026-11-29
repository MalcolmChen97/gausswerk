//! The tool strip on the viewport's left edge, the options bar above the
//! viewport, the status bar's usage hint and the Controls window.

use eframe::egui::{self, RichText};
use gw_core::DepthLimit;
use gw_plugin_api::{
    Asker, CameraMove, Menu, SelectionSettings, SharedOptions, StandardView, ToolGroup, icons,
};
use gw_plugin_kit::widgets;
use gw_render::{OrbitCamera, Projection};

use super::{GausswerkApp, menus, tool_keys};
use crate::viewport::ViewSettings;

/// Tool strip buttons, in points.
const STRIP_BUTTON: f32 = 28.0;
const STRIP_ICON: f32 = 18.0;
/// Height of the options bar's row, in points.
const BAR_HEIGHT: f32 = 24.0;

/// How to move the camera, after the tool's hint in the status bar.
const CAMERA_HINT: &str = "Middle drag: orbit (Shift: pan, Ctrl: zoom) · Middle click: focus · \
                           Right drag: fly";

impl GausswerkApp {
    /// The options bar and the tool strip, at the viewport tab's top and
    /// left. The viewport gets the rest of the tab.
    pub(super) fn toolbars(&mut self, ui: &mut egui::Ui) {
        let fill = ui.visuals().panel_fill;
        // In the Floating theme both are cards over the view, a gap apart.
        let floating = self.theme.floating();
        let (radius, gap) = if floating {
            (
                egui::CornerRadius::same(12),
                crate::theme::Theme::floating_gap(),
            )
        } else {
            (egui::CornerRadius::ZERO, 0)
        };
        egui::Panel::top("tool options")
            .frame(
                egui::Frame::new()
                    .fill(fill)
                    .corner_radius(radius)
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .outer_margin(egui::Margin {
                        bottom: gap,
                        ..egui::Margin::ZERO
                    }),
            )
            .show(ui, |ui| self.options_bar(ui));
        egui::Panel::left("tool strip")
            .resizable(false)
            .exact_size(STRIP_BUTTON + 8.0)
            .frame(
                egui::Frame::new()
                    .fill(fill)
                    .corner_radius(radius)
                    .inner_margin(egui::Margin::symmetric(4, 6)),
            )
            .show(ui, |ui| self.tool_strip(ui));
    }

    /// The tools by group; view buttons at the bottom. The
    /// view buttons are laid out first so they keep their place; the tools
    /// scroll in the space above them when the window is too short for all.
    fn tool_strip(&mut self, ui: &mut egui::Ui) {
        let mut chosen = None;
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            if strip_button(ui, self.windows.controls, icons::QUESTION, "Controls (F1)").clicked() {
                self.windows.controls ^= true;
            }
            if strip_button(ui, false, icons::FRAME_CORNERS, "Frame scene (Home)").clicked() {
                self.frame_scene();
            }
            // Here rather than in the options bar, whose room is the tools'.
            let camera = strip_button(ui, false, icons::CAMERA, "Camera options");
            egui::Popup::menu(&camera)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .layout(egui::Layout::top_down(egui::Align::Min))
                .show(|ui| self.camera_options(ui));
            ui.add(strip_separator());
            egui::ScrollArea::vertical()
                .id_salt("tool strip")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                        chosen = self.tool_buttons(ui);
                    });
                });
        });
        if let Some(tool) = chosen {
            self.set_tool(Some(tool));
        }
    }

    /// The tools by group; returns the one clicked, if any. (Clicking the
    /// active one keeps it.)
    fn tool_buttons(&mut self, ui: &mut egui::Ui) -> Option<usize> {
        let mut chosen = None;
        let tools = self.registry.tools_mut();
        let mut first = true;
        for group in ToolGroup::ALL {
            let mut members = (0..tools.len())
                .filter(|&i| tools[i].group() == group)
                .peekable();
            if members.peek().is_none() {
                continue;
            }
            if !std::mem::take(&mut first) {
                ui.add(strip_separator());
            }
            for i in members {
                let tool = &tools[i];
                let label = match tool.shortcut() {
                    Some(key) => format!("{} ({})", tool.name(), key.name()),
                    None => tool.name().to_owned(),
                };
                let active = self.active_tool == Some(i);
                let response = strip_button_with(ui, active, tool.icon(), &label, |ui| {
                    tool_tooltip(ui, tool.as_ref(), &label);
                });
                if response.clicked() {
                    chosen = Some(i);
                }
            }
        }
        chosen
    }

    /// The active tool's name and options: the shared ones it uses first,
    /// then its own.
    ///
    /// One row that scrolls sideways if it doesn't fit: wrapping would change
    /// the bar's height, and so move the viewport, when the tool changes.
    ///
    /// The view toggles keep the bar's right end; the options scroll in the
    /// room left of them.
    fn options_bar(&mut self, ui: &mut egui::Ui) {
        // The toggles first, right-aligned in one row's height (centered in
        // it, as the options are).
        let mut row = ui.available_rect_before_wrap();
        row.max.y = row.min.y + BAR_HEIGHT;
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(row)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        view_toggles(&mut right, &mut self.shared.view_settings, &mut self.camera);
        let toggles = right.min_rect();
        // The options in the rest, laid out as in the bar itself: a scroll
        // area squeezed to the row's height would put its scroll bar over
        // the widgets.
        let mut rest = ui.available_rect_before_wrap();
        rest.max.x = toggles.left() - ui.spacing().item_spacing.x;
        let mut left = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rest)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::horizontal()
            .id_salt("tool options")
            .show(&mut left, |ui| ui.horizontal(|ui| self.options_row(ui)));
        ui.advance_cursor_after_rect(left.min_rect() | toggles);
    }

    fn options_row(&mut self, ui: &mut egui::Ui) {
        // Fits icon buttons, so the bar is as high for every tool.
        ui.set_min_height(BAR_HEIGHT);
        ui.spacing_mut().slider_width = 90.0;
        if self.target.editing_axes {
            title(ui, icons::COMPASS, "Edit Axes");
            ui.label(RichText::new("Turns the selection's local axes, not the splats.").weak());
            return;
        }
        let Some(i) = self.active_tool else {
            return;
        };
        let has_selection = self.shared.counts.selected > 0;
        let distance = self.camera.distance;
        let (camera, busy, target) = (self.camera_focus(), self.busy(), self.transform_target());
        // Borrows `registry` only, so the settings below can be borrowed too.
        let tool = &mut self.registry.tools_mut()[i];
        title(ui, tool.icon(), tool.name());
        let shared = tool.shared_options();
        if shared.selection_mode || shared.whole_gaussian {
            ui.separator();
            selection_mode_ui(ui, &mut self.shared.selection_settings, shared);
        }
        if shared.depth_limit {
            ui.separator();
            depth_limit_ui(ui, &mut self.shared.selection_settings.depth, distance);
        }
        let mut auto_axes = false;
        if shared.orientation {
            ui.separator();
            auto_axes =
                widgets::orientation_row(ui, &mut self.shared.transform_settings, has_selection);
        }
        if shared.soft_selection {
            ui.separator();
            widgets::soft_selection_row(ui, &mut self.shared.transform_settings, distance);
        }
        // What it asks for is done with the panels' and menu items', at the
        // end of the frame.
        if let (Some(doc), Some(target)) = (&self.document, target) {
            let mut editor =
                self.shared
                    .context(doc, busy, target, camera, &mut self.frame_actions);
            editor.set_asker(Some(Asker::Tool(i)));
            separated(ui, |ui| tool.options_ui(ui, &mut editor));
        }
        if auto_axes {
            self.set_local_axes(None);
        }
    }

    /// The camera's options, in a popup from the tool strip.
    fn camera_options(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Camera").strong());
        // (Orthographic is a toggle at the options bar's right end.)
        if self.camera.projection == Projection::Perspective {
            let mut fov = self.camera.fov_y.to_degrees();
            let slider =
                egui::Slider::new(&mut fov, super::MIN_FOV_DEGREES..=super::MAX_FOV_DEGREES)
                    .suffix("°")
                    .text("FOV");
            if ui
                .add(slider)
                .on_hover_text("Vertical field of view.")
                .changed()
            {
                self.camera.fov_y = fov.to_radians();
            }
        }
        // Buttons rather than a submenu: the popup stays open, so several
        // views can be tried in a row.
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(240.0);
            for side in StandardView::ALL {
                let keys = ui.ctx().format_shortcut(&side.shortcut());
                if ui.button(side.label()).on_hover_text(keys).clicked() {
                    self.move_camera(CameraMove::Look(side));
                }
            }
        });
        ui.add(
            egui::Slider::new(&mut self.camera.fly_speed, 0.01..=100.0)
                .logarithmic(true)
                .text("Fly speed"),
        )
        .on_hover_text("The wheel changes it while flying.");
    }

    /// One line on how to use what's active, for the status bar.
    pub(super) fn usage_hint(&mut self, ctx: &egui::Context) -> String {
        if self.target.editing_axes {
            return "Drag the gizmo to turn the local axes · Ctrl: snap to 15° · Esc: done".into();
        }
        match self.active_tool {
            Some(i) => {
                let tool = &self.registry.tools_mut()[i];
                let usage = tool_keys::usage(ctx, tool.as_ref());
                let hint = if usage.is_empty() {
                    tool.name().to_owned()
                } else {
                    usage.join(" · ")
                };
                // The left button is the tool's, so how to move the camera
                // is what a newcomer needs to find.
                format!("{hint} · {CAMERA_HINT}")
            }
            None => CAMERA_HINT.into(),
        }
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
        egui::Window::new("Controls")
            .open(&mut self.windows.controls)
            .resizable(false)
            // Wide enough for the longest line, so nothing gets cut off.
            .min_width(640.0)
            .collapsible(false)
            .show(ctx, |ui| {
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
                section(
                    ui,
                    "Camera",
                    &[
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
                            "Zoom (towards the cursor with Zoom to the cursor, Scene panel)",
                        ),
                        (
                            "View cube",
                            "Click a face: look from that side; drag: orbit",
                        ),
                    ]
                    .into_iter()
                    // The View menu items' shortcuts (framing, standard views).
                    .chain(view_keys.iter().map(|(k, n)| (k.as_str(), n.as_str())))
                    .collect::<Vec<_>>(),
                );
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
                section(ui, "Tools", &tool_rows);
                if let Some((name, rows)) = &active
                    && !rows.is_empty()
                {
                    let rows: Vec<_> = rows.iter().map(|(k, a)| (k.as_str(), a.as_str())).collect();
                    section(ui, &format!("{name} (the active tool)"), &rows);
                }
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
                section(ui, "Editing", &editing);
            });
    }
}

/// A line between the tool strip's groups, tighter than egui's.
fn strip_separator() -> egui::Separator {
    egui::Separator::default().spacing(4.0)
}

/// A tool strip button: an icon, with `label` as its tooltip and its
/// accessible name.
fn strip_button(ui: &mut egui::Ui, selected: bool, icon: &str, label: &str) -> egui::Response {
    strip_button_with(ui, selected, icon, label, |ui| {
        ui.label(label);
    })
}

/// A tool strip button with the tooltip `tooltip` draws; `label` is its
/// accessible name.
fn strip_button_with(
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
fn tool_tooltip(ui: &mut egui::Ui, tool: &dyn gw_plugin_api::Tool, label: &str) {
    ui.set_max_width(280.0);
    ui.label(RichText::new(label).strong());
    if let Some(description) = tool.description() {
        ui.label(description);
    }
    let usage = tool_keys::usage(ui.ctx(), tool);
    if !usage.is_empty() {
        let lines = usage.join(" · ").replace(" · ", "\n");
        ui.label(RichText::new(lines).weak().small());
    }
}

/// The viewport toggles at the options bar's right end, right to left:
/// the splat rings and Mip-Splatting filter, the overlays, then the projection.
fn view_toggles(ui: &mut egui::Ui, view: &mut ViewSettings, camera: &mut OrbitCamera) {
    let toggle = |ui: &mut egui::Ui, on: &mut bool, icon, label| {
        let response = widgets::icon_toggle(ui, *on, icon, label);
        if response.clicked() {
            *on ^= true;
        }
        response
    };
    toggle(ui, &mut view.rings, icons::CIRCLES_THREE, "Splat rings (O)")
        .on_hover_text(ViewSettings::RINGS_HELP);
    toggle(
        ui,
        &mut view.mip_filter,
        icons::WAVE_SINE,
        "Mip-Splatting filter (M)",
    )
    .on_hover_text(ViewSettings::MIP_FILTER_HELP);
    ui.separator();
    toggle(ui, &mut view.view_cube, icons::CUBE_FOCUS, "View cube")
        .on_hover_text("Click a face to look from that side; drag to orbit.");
    toggle(
        ui,
        &mut view.origin_axes,
        icons::VECTOR_THREE,
        "Origin axes",
    )
    .on_hover_text("The world X, Y and Z axes at the origin.");
    toggle(ui, &mut view.grid, icons::GRID_FOUR, "Grid")
        .on_hover_text("Lines on the ground plane, with the horizontal axes in color.");
    ui.separator();
    let ortho = camera.projection == Projection::Orthographic;
    if widgets::icon_toggle(ui, ortho, icons::PERSPECTIVE, "Orthographic (5)")
        .on_hover_text("Off: perspective.")
        .clicked()
    {
        camera.toggle_projection();
    }
    ui.separator();
}

fn title(ui: &mut egui::Ui, icon: &str, name: &str) {
    ui.label(RichText::new(format!("{icon} {name}")).strong());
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
    if shared.whole_gaussian {
        ui.checkbox(&mut settings.whole_gaussian, "Whole Gaussian")
            .on_hover_text(
                "Select every splat (and mesh face) the shape touches, not only those whose \
                 center is inside.",
            );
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
