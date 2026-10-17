//! The dockable tab layout and what each tab shows.

use eframe::egui;
use egui_dock::{DockState, NodeIndex, TabViewer};
use gw_core::{DepthLimit, SelectionMode};
use gw_plugin_api::{CameraFocus, EditorContext, ToolAction, ToolContext, ViewInfo};

use super::GausswerkApp;
use crate::viewport;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Tab {
    Viewport,
    Tools,
    Scene,
    History,
    /// Environment, sun and exposure.
    Lighting,
    /// A plugin panel, by title.
    Panel(String),
}

impl Tab {
    pub fn title(&self) -> &str {
        match self {
            Self::Viewport => "Viewport",
            Self::Tools => "Tools",
            Self::Scene => "Scene",
            Self::History => "History",
            Self::Lighting => "Lighting",
            Self::Panel(title) => title,
        }
    }
}

/// Tools on the left, the viewport in the middle, plugin panels and the scene
/// info on the right with the history below them.
pub fn default_layout(panels: &[String]) -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Viewport]);
    let surface = dock.main_surface_mut();
    let [center, _left] = surface.split_left(NodeIndex::root(), 0.17, vec![Tab::Tools]);
    // The Layers panel gets its own slot; other panels share the top one.
    let (layers, others): (Vec<Tab>, Vec<Tab>) = panels
        .iter()
        .cloned()
        .map(Tab::Panel)
        .partition(|t| t.title() == "Layers");
    let mut right_tabs = others;
    right_tabs.push(Tab::Lighting);
    right_tabs.push(Tab::Scene);
    let [_center, right] = surface.split_right(center, 0.7, right_tabs);
    let [_top, below] = surface.split_below(right, 0.42, vec![Tab::History]);
    if !layers.is_empty() {
        // Layers between the top panels and the history.
        surface.split_above(below, 0.6, layers);
    }
    dock
}

/// A saved layout, plus any panels it doesn't know about yet (added since
/// it was saved).
pub fn with_panels(mut dock: DockState<Tab>, panels: &[String]) -> DockState<Tab> {
    if dock.find_tab(&Tab::Viewport).is_none() {
        return default_layout(panels);
    }
    let new_tabs = panels
        .iter()
        .cloned()
        .map(Tab::Panel)
        .chain([Tab::Lighting]);
    for tab in new_tabs {
        if dock.find_tab(&tab).is_none() {
            dock.push_to_first_leaf(tab);
        }
    }
    dock
}

impl TabViewer for GausswerkApp {
    type Tab = Tab;

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::new(("tab", tab.title()))
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Viewport => self.viewport_tab(ui),
            Tab::Tools => self.tools_tab(ui),
            Tab::Scene => self.scene_tab(ui),
            Tab::History => self.history_tab(ui),
            Tab::Lighting => self.lighting_tab(ui),
            Tab::Panel(title) => self.plugin_panel_tab(ui, title),
        }
    }

    fn is_closeable(&self, tab: &Tab) -> bool {
        *tab != Tab::Viewport
    }

    /// The viewport paints its own background.
    fn clear_background(&self, tab: &Tab) -> bool {
        *tab != Tab::Viewport
    }

    /// The viewport fills its tab edge to edge.
    fn tab_style_override(
        &self,
        tab: &Tab,
        global: &egui_dock::TabStyle,
    ) -> Option<egui_dock::TabStyle> {
        (*tab == Tab::Viewport).then(|| {
            let mut style = global.clone();
            style.tab_body.inner_margin = egui::Margin::ZERO;
            style.tab_body.stroke = egui::Stroke::NONE;
            style
        })
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        if *tab == Tab::Viewport {
            [false, false]
        } else {
            [false, true]
        }
    }
}

impl GausswerkApp {
    fn viewport_tab(&mut self, ui: &mut egui::Ui) {
        let response = viewport::allocate(ui);
        let rect = response.rect;
        self.viewport_rect = rect;
        ui.painter()
            .rect_filled(rect, 0.0, egui::Color32::from_gray(20));
        if self.render_state.is_none() || self.document.is_none() {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                &self.status,
                egui::FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
            return;
        }
        // Reserve the splats' place under any tool overlays; the shape is
        // filled in once every tab has had its say this frame.
        let slot = ui.painter().add(egui::Shape::Noop);
        self.viewport_slot = Some((ui.painter().clone(), slot, rect));

        let tool_active = self.active_tool.is_some() || self.editing_axes;
        viewport::navigate(
            ui,
            &response,
            &mut self.camera,
            tool_active,
            &mut self.navigation,
            &mut self.walk,
            &mut self.walk_settings,
            self.document.as_deref(),
        );
        if self.walk.navigating {
            self.navigation_hint(ui, rect);
        }
        // Double-click focuses on what's under the cursor. With a tool active,
        // plain clicks are the tool's, so Alt is needed, as for orbiting.
        let (double, alt, pos) = ui.input(|i| {
            (
                // egui reports a double-click shortly after another click as a
                // triple click.
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
                    || i.pointer
                        .button_triple_clicked(egui::PointerButton::Primary),
                i.modifiers.alt,
                i.pointer.interact_pos(),
            )
        });
        if double
            && (alt || !tool_active)
            && let Some(pos) = pos
        {
            self.request_focus(pos, ui.ctx().pixels_per_point());
        }

        let selection_busy = self.pending_selection.is_some()
            && self
                .with_gpu_splats(|splats, _| splats.selection_pending())
                .unwrap_or(false);
        let camera = self.camera_focus();
        let (Some(doc), Some(target)) = (&self.document, self.frame_target) else {
            return;
        };
        // While the local axes are edited, their gizmo takes the tool's place.
        // `dyn Tool` lets either one be used through the same reference.
        let tool: &mut dyn gw_plugin_api::Tool = match self.active_tool {
            _ if self.editing_axes => &mut self.axes_editor,
            Some(i) => self.registry.tools_mut()[i].as_mut(),
            None => return,
        };
        let painter = ui.painter_at(rect);
        let view = ViewInfo {
            view: self.camera.view_matrix(),
            proj: self
                .camera
                .projection_matrix(rect.width() / rect.height().max(1.0)),
        };
        // The tool's actions are kept apart first, to see whether it is
        // previewing a transform (which panels then show next frame).
        let mut actions = Vec::new();
        // Disjoint field borrows: the tool comes from `registry` (or is the
        // axes editor) while the context borrows `document` and the settings.
        let editor = EditorContext::new(
            doc,
            &mut self.selection_settings,
            &mut self.transform_settings,
            selection_busy,
            self.jobs.running().map(|(name, _)| name),
            target,
            camera,
            self.tool_preview,
            &mut actions,
        );
        let mut ctx = ToolContext {
            ui,
            response: &response,
            painter: &painter,
            view,
            editor,
        };
        tool.update(&mut ctx);
        self.next_tool_preview = actions.iter().find_map(|a| match a {
            ToolAction::PreviewTransform(delta) => Some(*delta),
            _ => None,
        });
        self.frame_actions.extend(actions);
    }

    /// Which way right-drag moves, and how to switch, in the viewport's corner.
    fn navigation_hint(&self, ui: &egui::Ui, rect: egui::Rect) {
        let mut text = if self.walk.enabled {
            format!(
                "Walk · Tab: fly · E: take off · Space: jump · Ctrl: crouch · Wheel: player size \
                 ({:.3} units per meter)",
                self.walk_settings.units_per_meter
            )
        } else {
            "Fly · Tab: walk".to_owned()
        };
        if let Some(note) = self.walk.note() {
            text = format!("{text}\n{note}");
        }
        let painter = ui.painter_at(rect);
        let font = egui::FontId::proportional(13.0);
        let galley = painter.layout_no_wrap(text, font, egui::Color32::WHITE);
        let pos = rect.left_top() + egui::vec2(10.0, 8.0);
        let background = egui::Rect::from_min_size(pos, galley.size()).expand(5.0);
        painter.rect_filled(background, 4.0, egui::Color32::from_black_alpha(140));
        painter.galley(pos, galley, egui::Color32::WHITE);
    }

    fn camera_focus(&self) -> CameraFocus {
        CameraFocus {
            target: self.camera.target,
            distance: self.camera.distance,
            // `to_y_up` turns the scene's up axis to +Y; its inverse turns +Y to it.
            up_frame: self.camera.up.to_y_up().inverse(),
            eye: self.camera.eye(),
        }
    }

    fn tools_tab(&mut self, ui: &mut egui::Ui) {
        let mut chosen = None;
        if ui
            .selectable_label(self.active_tool.is_none(), "Navigate (Esc)")
            .clicked()
        {
            chosen = Some(None);
        }
        for (i, tool) in self.registry.tools_mut().iter().enumerate() {
            let label = match tool.shortcut() {
                Some(key) => format!("{} ({})", tool.name(), key.name()),
                None => tool.name().to_owned(),
            };
            if ui
                .selectable_label(self.active_tool == Some(i), label)
                .clicked()
            {
                chosen = Some(Some(i));
            }
        }
        if let Some(tool) = chosen {
            self.set_tool(tool);
        }

        if let Some(i) = self.active_tool {
            ui.separator();
            if self.registry.tools_mut()[i].uses_selection_settings() {
                ui.label("Selection mode");
                ui.horizontal_wrapped(|ui| {
                    for mode in SelectionMode::ALL {
                        ui.selectable_value(&mut self.selection_settings.mode, mode, mode.label());
                    }
                });
                ui.label(
                    egui::RichText::new("Hold Shift to add, Ctrl to subtract, both to intersect.")
                        .small()
                        .weak(),
                );
                ui.checkbox(
                    &mut self.selection_settings.whole_gaussian,
                    "Whole Gaussian",
                )
                .on_hover_text(
                    "Select every splat the shape touches, not only those whose center \
                         is inside.",
                );
            }
            if self.registry.tools_mut()[i].uses_depth_limit() {
                depth_limit_ui(ui, &mut self.selection_settings.depth, self.camera.distance);
                ui.separator();
            }
            if self.registry.tools_mut()[i].uses_orientation() {
                let has_selection = self.counts.selected > 0;
                if gw_tools::orientation_row(ui, &mut self.transform_settings, has_selection) {
                    self.set_local_axes(None);
                }
            }
            self.registry.tools_mut()[i].options_ui(ui);
        }

        ui.separator();
        ui.label(egui::RichText::new("Camera").strong());
        ui.label(
            egui::RichText::new(
                "Right drag: fly (WASD, Q/E, Shift/Ctrl, wheel = speed)\n\
                 Tab while right-dragging: walk (Space: jump, Ctrl: crouch, E: take off, wheel = size)\n\
                 Middle drag: pan · Wheel: zoom · F: frame\n\
                 Left drag: orbit (Alt + left with a tool)\n\
                 Double-click: focus on the point (Alt + double-click with a tool)\n\
                 1 / 3 / 7: front / right / top (Ctrl: opposite) · 5: orthographic",
            )
            .small()
            .weak(),
        );
    }

    fn scene_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(doc) = &self.document {
            egui::Grid::new("scene info").num_columns(2).show(ui, |ui| {
                ui.label("File");
                ui.label(&self.file_name);
                ui.end_row();
                ui.label("Splats");
                ui.label(format!("{}", doc.splats.len()));
                ui.end_row();
                ui.label("Deleted");
                ui.label(format!("{}", self.counts.deleted));
                ui.end_row();
                ui.label("Selected");
                ui.label(format!("{}", self.counts.selected));
                ui.end_row();
                ui.label("Hidden");
                ui.label(format!("{}", self.counts.hidden));
                ui.end_row();
                ui.label("Locked");
                ui.label(format!("{}", self.counts.locked));
                ui.end_row();
                ui.label("SH coefficients");
                ui.label(format!("{} per splat", 3 + doc.splats.sh_rest_count));
                ui.end_row();
                let meshes = doc
                    .layers
                    .iter()
                    .filter(|l| !l.removed)
                    .filter_map(|l| l.mesh_scene())
                    .map(|s| s.stats())
                    .fold((0, 0, 0), |(m, t, v), s| {
                        (m + s.meshes, t + s.triangles, v + s.vertices)
                    });
                if meshes.0 > 0 {
                    ui.label("Meshes");
                    ui.label(format!("{}", meshes.0));
                    ui.end_row();
                    ui.label("Triangles");
                    ui.label(format!("{}", meshes.1));
                    ui.end_row();
                    ui.label("Vertices");
                    ui.label(format!("{}", meshes.2));
                    ui.end_row();
                }
            });
            ui.separator();
        }
        self.view_settings_ui(ui);
    }

    fn lighting_tab(&mut self, ui: &mut egui::Ui) {
        use crate::lighting::CaptureState;
        let capture = match &self.environment_capture {
            Some(capture) => CaptureState::Running(capture.progress()),
            None if self.document.as_ref().is_some_and(|d| !d.splats.is_empty()) => {
                CaptureState::Ready
            }
            None => CaptureState::Unavailable,
        };
        let actions = crate::lighting::lighting_ui(
            ui,
            &mut self.lighting,
            self.environment.as_ref(),
            capture,
        );
        if actions.capture_environment {
            self.start_environment_capture();
        }
        if actions.load_environment {
            self.loader
                .open_dialog(ui.ctx(), crate::loader::LoadMode::Environment);
        }
        if actions.default_environment {
            self.set_environment(None);
        }
    }

    fn history_tab(&mut self, ui: &mut egui::Ui) {
        let done: Vec<String> = self.history.done_names().map(str::to_owned).collect();
        let undone: Vec<String> = self.history.undone_names().map(str::to_owned).collect();
        let enabled = self.can_edit();
        // Clicking an entry undoes or redoes up to and including it.
        let mut target: Option<isize> = None;
        ui.add_enabled_ui(enabled, |ui| {
            if ui.selectable_label(done.is_empty(), "Original").clicked() {
                target = Some(-(done.len() as isize));
            }
            for (i, name) in done.iter().enumerate() {
                let current = i + 1 == done.len();
                if ui.selectable_label(current, name).clicked() {
                    target = Some(i as isize + 1 - done.len() as isize);
                }
            }
            for (i, name) in undone.iter().enumerate() {
                let text = egui::RichText::new(name).weak();
                if ui.selectable_label(false, text).clicked() {
                    target = Some(i as isize + 1);
                }
            }
        });
        match target {
            Some(steps) if steps < 0 => (0..-steps).for_each(|_| self.undo_document()),
            Some(steps) => (0..steps).for_each(|_| self.redo_document()),
            None => {}
        }
    }

    fn plugin_panel_tab(&mut self, ui: &mut egui::Ui, title: &str) {
        let camera = self.camera_focus();
        let (Some(doc), Some(target)) = (&self.document, self.frame_target) else {
            ui.label(egui::RichText::new("Open a file to edit.").weak());
            return;
        };
        let Some(panel) = self
            .registry
            .panels_mut()
            .iter_mut()
            .find(|p| p.title() == title)
        else {
            ui.label(egui::RichText::new("This panel's plugin is not loaded.").weak());
            return;
        };
        let mut ctx = EditorContext::new(
            doc,
            &mut self.selection_settings,
            &mut self.transform_settings,
            self.pending_selection.is_some(),
            self.jobs.running().map(|(name, _)| name),
            target,
            camera,
            self.tool_preview,
            &mut self.frame_actions,
        );
        panel.ui(ui, &mut ctx);
    }
}

/// The selection depth limit: Off / Surface / Range and their settings.
/// `distance` is the camera's distance to its target, for a default range.
fn depth_limit_ui(ui: &mut egui::Ui, depth: &mut DepthLimit, distance: f32) {
    ui.horizontal_wrapped(|ui| {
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
    });
    match depth {
        DepthLimit::Off => {}
        DepthLimit::Surface { tolerance } => {
            ui.label("Reach behind the surface");
            ui.add(
                egui::Slider::new(tolerance, 0.0..=0.5)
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
            ui.horizontal_wrapped(|ui| {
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
            });
        }
    }
}
