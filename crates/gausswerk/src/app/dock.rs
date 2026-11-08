//! The dockable tab layout and what each tab shows.

use eframe::egui;
use egui_dock::{DockState, NodeIndex, TabViewer};
use gw_plugin_api::{
    CameraFocus, OverlayContext, PanelCategory, ScenePainter, ToolAction, ToolContext, ViewInfo,
    icons,
};
use gw_plugin_kit::widgets::format_count;

use gw_render::Projection;

use super::{GausswerkApp, ViewportSlot, panel_infos};
use crate::viewport;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Tab {
    Viewport,
    /// No longer shown (tools are in the viewport's tool strip); kept so
    /// layouts saved with it still load. [`with_panels`] drops it.
    Tools,
    Scene,
    History,
    /// What belongs to what's being worked on: the active tool, and the
    /// plugin panels that are its sections (Transform, Layer).
    Properties,
    /// No longer shown: lighting is a plugin panel now ("Lighting"), which
    /// [`with_panels`] puts in its place. Kept so layouts saved with it
    /// still load.
    Lighting,
    /// A plugin panel, by title.
    Panel(String),
}

/// A plugin panel's tab title and what it is for.
#[derive(Clone, Debug)]
pub struct PanelInfo {
    pub title: String,
    pub category: PanelCategory,
    /// It opens as a floating dialog, never in the dock
    /// ([`gw_plugin_api::Panel::is_dialog`]).
    pub dialog: bool,
    /// It's a section of the Properties tab, never a tab of its own
    /// ([`gw_plugin_api::Panel::in_properties`]). Never true for a dialog.
    pub section: bool,
    /// [`gw_plugin_api::Panel::icon`].
    pub icon: String,
}

impl Tab {
    pub fn title(&self) -> &str {
        match self {
            Self::Viewport => "Viewport",
            Self::Tools => "Tools",
            Self::Scene => "Scene",
            Self::History => "History",
            Self::Properties => "Properties",
            Self::Lighting => "Lighting",
            Self::Panel(title) => title,
        }
    }

    /// The Window menu's group; `None` for the viewport, which is always open.
    pub fn category(&self, panels: &[PanelInfo]) -> Option<PanelCategory> {
        Some(match self {
            Self::Viewport | Self::Tools => return None,
            Self::Scene => PanelCategory::Scene,
            Self::Lighting => PanelCategory::Setup,
            Self::History | Self::Properties => PanelCategory::Edit,
            Self::Panel(title) => panels
                .iter()
                .find(|p| p.title == *title)
                .map_or(PanelCategory::Other, |p| p.category),
        })
    }

    /// Shown before its title on its tab and in the command palette.
    pub fn icon<'a>(&self, panels: &'a [PanelInfo]) -> &'a str {
        match self {
            Self::Viewport => icons::CUBE,
            Self::Tools => icons::WRENCH,
            Self::Scene => icons::INFO,
            Self::Lighting => icons::SUN,
            Self::History => icons::CLOCK_COUNTER_CLOCKWISE,
            Self::Properties => icons::SLIDERS,
            Self::Panel(title) => panels
                .iter()
                .find(|p| p.title == *title)
                .map_or(PanelCategory::Other.icon(), |p| p.icon.as_str()),
        }
    }
}

/// Every tab that can be closed and opened again, panels in registration
/// order. Not the dialogs and sections of Properties, which are never in
/// the dock.
pub fn closable_tabs(panels: &[PanelInfo]) -> Vec<Tab> {
    let mut tabs = vec![Tab::Properties, Tab::Scene, Tab::History];
    tabs.extend(
        panels
            .iter()
            .filter(|p| !p.dialog && !p.section)
            .map(|p| Tab::Panel(p.title.clone())),
    );
    tabs
}

/// Whether `title` is a panel that opens as a dialog.
pub fn is_dialog(panels: &[PanelInfo], title: &str) -> bool {
    panels.iter().any(|p| p.title == title && p.dialog)
}

/// Whether `title` is a panel shown as a section of the Properties tab.
pub fn is_section(panels: &[PanelInfo], title: &str) -> bool {
    panels.iter().any(|p| p.title == title && p.section)
}

/// The viewport on the left; on the right the scene panels (layers,
/// outliner), then properties, exact edits and setup (lighting, captures)
/// with info and history, then the panels that make or process splats.
pub fn default_layout(panels: &[PanelInfo]) -> DockState<Tab> {
    let tabs_of = |categories: &[PanelCategory]| tabs_of(panels, categories);
    let scene = tabs_of(&[PanelCategory::Scene]);
    let mut edit = vec![Tab::Properties];
    edit.extend(tabs_of(&[PanelCategory::Edit, PanelCategory::Setup]));
    edit.extend([Tab::Scene, Tab::History]);
    let operations = tabs_of(&[
        PanelCategory::Generate,
        PanelCategory::Process,
        PanelCategory::Other,
    ]);

    let mut dock = DockState::new(vec![Tab::Viewport]);
    let surface = dock.main_surface_mut();
    // `fraction` is the share of the left or upper node.
    let [_viewport, mut edit_node] = surface.split_right(NodeIndex::root(), 0.74, edit);
    if !scene.is_empty() {
        [edit_node, _] = surface.split_above(edit_node, 0.25, scene);
    }
    if !operations.is_empty() {
        surface.split_below(edit_node, 0.45, operations);
    }
    dock
}

/// For setting the scene up: the setup panels (lighting, captures) take the
/// upper part of a wider right column, the scene panels and properties the
/// rest. The default layout if there are no setup panels.
pub fn setup_layout(panels: &[PanelInfo]) -> DockState<Tab> {
    let setup = tabs_of(panels, &[PanelCategory::Setup]);
    if setup.is_empty() {
        return default_layout(panels);
    }
    let mut rest = vec![Tab::Properties];
    rest.extend(tabs_of(
        panels,
        &[
            PanelCategory::Scene,
            PanelCategory::Edit,
            PanelCategory::Generate,
            PanelCategory::Process,
            PanelCategory::Other,
        ],
    ));
    rest.extend([Tab::Scene, Tab::History]);
    let mut dock = DockState::new(vec![Tab::Viewport]);
    let surface = dock.main_surface_mut();
    let [_viewport, rest_node] = surface.split_right(NodeIndex::root(), 0.66, rest);
    surface.split_above(rest_node, 0.6, setup);
    dock
}

/// The docked panels (not dialogs or sections) of `categories`, in
/// registration order.
fn tabs_of(panels: &[PanelInfo], categories: &[PanelCategory]) -> Vec<Tab> {
    panels
        .iter()
        .filter(|p| !p.dialog && !p.section && categories.contains(&p.category))
        .map(|p| Tab::Panel(p.title.clone()))
        .collect()
}

/// The titles of every tab that can be closed, to save with a layout: on
/// loading it, [`with_panels`] adds only tabs that aren't among them.
pub fn known_tabs(panels: &[PanelInfo]) -> Vec<String> {
    closable_tabs(panels)
        .iter()
        .map(|t| t.title().to_owned())
        .collect()
}

/// A saved layout, without the old Tools tab or panels that are dialogs or
/// sections of Properties now, and with any panels it doesn't know about
/// yet (added since it was saved). `known`: the tabs there were when it was
/// saved ([`known_tabs`]); a tab among them that the layout lacks was closed
/// and stays closed. `None` for layouts saved before that was kept: they
/// get every tab they lack.
pub fn with_panels(
    mut dock: DockState<Tab>,
    panels: &[PanelInfo],
    known: Option<&[String]>,
) -> DockState<Tab> {
    if dock.find_tab(&Tab::Viewport).is_none() {
        return default_layout(panels);
    }
    if let Some(path) = dock.find_tab(&Tab::Tools) {
        dock.remove_tab(path);
    }
    // The Lighting tab became the Lighting panel: where it was.
    let lighting = Tab::Panel("Lighting".into());
    if dock.find_tab(&lighting).is_none() {
        for (_, tab) in dock.iter_all_tabs_mut() {
            if *tab == Tab::Lighting {
                *tab = lighting.clone();
            }
        }
    }
    if let Some(path) = dock.find_tab(&Tab::Lighting) {
        dock.remove_tab(path);
    }
    // Panels that became sections of Properties: it goes where the first
    // of them was.
    let sections: Vec<Tab> = panels
        .iter()
        .filter(|p| p.section)
        .map(|p| Tab::Panel(p.title.clone()))
        .collect();
    if dock.find_tab(&Tab::Properties).is_none()
        && let Some((_, tab)) = dock
            .iter_all_tabs_mut()
            .find(|(_, tab)| sections.contains(tab))
    {
        *tab = Tab::Properties;
    }
    for panel in panels.iter().filter(|p| p.dialog || p.section) {
        if let Some(path) = dock.find_tab(&Tab::Panel(panel.title.clone())) {
            dock.remove_tab(path);
        }
    }
    for tab in closable_tabs(panels) {
        let closed = known.is_some_and(|known| known.iter().any(|t| t == tab.title()));
        if !closed && dock.find_tab(&tab).is_none() {
            add_tab(&mut dock, tab, panels);
        }
    }
    dock
}

/// Shows `tab`: makes it the active tab of its group, adding it next to
/// tabs of the same category if it isn't open.
pub fn show_tab(dock: &mut DockState<Tab>, tab: Tab, panels: &[PanelInfo]) {
    let path = match dock.find_tab(&tab) {
        Some(path) => path,
        None => {
            add_tab(dock, tab.clone(), panels);
            let Some(path) = dock.find_tab(&tab) else {
                return;
            };
            path
        }
    };
    // Can't fail: the path was just found.
    let _ = dock.set_active_tab(path);
    dock.set_focused_node_and_surface(path.node_path());
}

/// Adds `tab` to the group of the first open tab of its category, else to
/// any group but the viewport's, else to a new group right of the viewport.
fn add_tab(dock: &mut DockState<Tab>, tab: Tab, panels: &[PanelInfo]) {
    let category = tab.category(panels);
    let open = |dock: &DockState<Tab>, same_category: bool| {
        dock.iter_all_tabs()
            .find(|(_, t)| {
                **t != Tab::Viewport && (!same_category || t.category(panels) == category)
            })
            .map(|(path, _)| path.node_path())
    };
    let node = open(dock, true).or_else(|| open(dock, false));
    match node.and_then(|node| dock.leaf_mut(node).ok()) {
        Some(leaf) => leaf.append_tab(tab),
        None => {
            let surface = dock.main_surface_mut();
            let viewport = surface
                .find_tab(&Tab::Viewport)
                .map_or(NodeIndex::root(), |(node, _)| node);
            surface.split_right(viewport, 0.74, vec![tab]);
        }
    }
}

impl TabViewer for GausswerkApp {
    type Tab = Tab;

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        let panels = panel_infos(&mut self.registry);
        format!("{}  {}", tab.icon(&panels), tab.title()).into()
    }

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::new(("tab", tab.title()))
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Viewport => self.viewport_tab(ui),
            Tab::Tools | Tab::Lighting => {}
            Tab::Scene => self.scene_tab(ui),
            Tab::History => self.history_tab(ui),
            Tab::Properties => self.properties_tab(ui),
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
    pub(super) fn viewport_tab(&mut self, ui: &mut egui::Ui) {
        self.toolbars(ui);
        // In the Floating theme the gap under the options bar, which shows
        // the scene, is the viewport's too: a drag can start there.
        let gap = if self.theme.floating() {
            f32::from(crate::theme::Theme::floating_gap())
        } else {
            0.0
        };
        let response = viewport::allocate(ui, gap);
        let rect = response.rect;
        self.viewport_rect = rect;
        let (primary_down, primary_released, alt) = ui.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.modifiers.alt,
            )
        });
        // Alt + left drag orbits: Escape then isn't about the tool's drag.
        self.viewport_press = primary_down && !alt && response.is_pointer_button_down_on();
        // Over once the button is up, after the frame it went up in (whose
        // release would otherwise be a click).
        self.press_cancelled &= primary_down || primary_released;
        // Where the view is drawn: under the whole window in the Floating
        // theme (its slots reserved before the panels), else in the tab.
        let render_rect = self.backdrop.as_ref().map_or(rect, |b| b.rect);
        // The background behind splats (the scene renderer paints the same
        // over it when it draws meshes or an environment).
        let (bottom, top) = self.theme.viewport_background();
        let color = |[r, g, b]: [u8; 3]| egui::Color32::from_rgb(r, g, b);
        let mut gradient = egui::Mesh::default();
        gradient.colored_vertex(render_rect.left_top(), color(top));
        gradient.colored_vertex(render_rect.right_top(), color(top));
        gradient.colored_vertex(render_rect.right_bottom(), color(bottom));
        gradient.colored_vertex(render_rect.left_bottom(), color(bottom));
        gradient.add_triangle(0, 1, 2);
        gradient.add_triangle(0, 2, 3);
        match &self.backdrop {
            Some(backdrop) => backdrop.painter.set(backdrop.gradient, gradient),
            None => {
                ui.painter().add(gradient);
            }
        }
        if self.render_state.is_some() && self.document.is_none() {
            self.welcome(ui, rect);
            return;
        }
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
        let (painter, slot) = match &self.backdrop {
            Some(backdrop) => (backdrop.painter.clone(), backdrop.scene),
            None => (ui.painter().clone(), ui.painter().add(egui::Shape::Noop)),
        };
        self.scene_painter = ScenePainter::new(ui.ctx().pixels_per_point());
        self.viewport_slot = Some(ViewportSlot {
            painter,
            slot,
            rect,
            render_rect,
        });
        self.plugin_overlays(ui, rect);
        self.draw_origin_axes(ui.painter(), rect);
        self.view_cube(ui, rect);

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
        self.viewport_menu(&response);
        self.selection_bar(ui.ctx(), rect);
        if self.walk.navigating {
            self.navigation_hint(ui, rect);
        } else if self.walk.rescaled && self.commit_units_per_meter() {
            self.walk.rescaled = false;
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
        if self.active_tool.is_none() && !self.editing_axes {
            return;
        }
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
        let editor = editor_context!(self, doc, target, camera, selection_busy, &mut actions);
        // While the local axes are edited, their gizmo takes the tool's place.
        // `dyn Tool` lets either one be used through the same reference.
        // (Disjoint field borrows: the tool comes from `registry`, or is the
        // axes editor, while the context borrows `document` and the settings.)
        let tool: &mut dyn gw_plugin_api::Tool = match self.active_tool {
            _ if self.editing_axes => &mut self.axes_editor,
            Some(i) => self.registry.tools_mut()[i].as_mut(),
            None => return,
        };
        let mut ctx = ToolContext {
            ui,
            response: &response,
            painter: &painter,
            scene: &self.scene_painter,
            view,
            editor,
        };
        if self.press_cancelled {
            tool.cancel_drag(&mut ctx);
        } else {
            tool.update(&mut ctx);
        }
        self.next_tool_preview = actions.iter().find_map(|a| match a {
            ToolAction::PreviewTransform(delta) => Some(*delta),
            _ => None,
        });
        self.frame_actions.extend(actions);
    }

    /// Lets every panel, then every tool that isn't running, draw over the
    /// viewport ([`gw_plugin_api::Panel::viewport_overlay`],
    /// [`gw_plugin_api::Tool::viewport_overlay`]).
    fn plugin_overlays(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        let Some(doc) = &self.document else {
            return;
        };
        let painter = ui.painter_at(rect);
        let mut ctx = OverlayContext {
            document: doc,
            painter: &painter,
            scene: &self.scene_painter,
            rect,
            view: ViewInfo {
                view: self.camera.view_matrix(),
                proj: self
                    .camera
                    .projection_matrix(rect.width() / rect.height().max(1.0)),
            },
            open: true,
        };
        for panel in self.registry.panels_mut() {
            ctx.open = if panel.is_dialog() {
                self.dialogs.is_open(panel.title())
            } else if panel.in_properties() {
                self.docked.contains(&Tab::Properties)
            } else {
                let title = panel.title();
                self.docked
                    .iter()
                    .any(|t| matches!(t, Tab::Panel(t) if t == title))
            };
            panel.viewport_overlay(&ctx);
        }
        ctx.open = true;
        // While the local axes are edited, their gizmo runs instead of the
        // active tool, so that tool draws its overlay too.
        let running = self.active_tool.filter(|_| !self.editing_axes);
        for (i, tool) in self.registry.tools_mut().iter_mut().enumerate() {
            if Some(i) != running {
                tool.viewport_overlay(&ctx);
            }
        }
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

    pub(super) fn camera_focus(&self) -> CameraFocus {
        CameraFocus {
            target: self.camera.target,
            distance: self.camera.distance,
            // `to_y_up` turns the scene's up axis to +Y; its inverse turns +Y to it.
            up_frame: self.camera.up.to_y_up().inverse(),
            eye: self.camera.eye(),
            orthographic: self.camera.projection == Projection::Orthographic,
        }
    }

    fn scene_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(doc) = &self.document {
            egui::Grid::new("scene info").num_columns(2).show(ui, |ui| {
                ui.label("File");
                ui.label(&self.file_name);
                ui.end_row();
                ui.label("Splats");
                ui.label(format_count(doc.splats().len()));
                ui.end_row();
                ui.label("Deleted");
                ui.label(format_count(self.counts.deleted));
                ui.end_row();
                ui.label("Selected");
                ui.label(format_count(self.counts.selected));
                ui.end_row();
                if self.face_counts.selected > 0 {
                    ui.label("Selected faces");
                    ui.label(format_count(self.face_counts.selected));
                    ui.end_row();
                }
                ui.label("Hidden");
                ui.label(format_count(self.counts.hidden));
                ui.end_row();
                ui.label("Locked");
                ui.label(format_count(self.counts.locked));
                ui.end_row();
                ui.label("SH coefficients");
                ui.label(format!("{} per splat", 3 + doc.splats().sh_rest_count));
                ui.end_row();
                let meshes = doc
                    .layers()
                    .iter()
                    .filter(|l| !l.removed)
                    .filter_map(|l| l.mesh_scene())
                    .map(|s| s.stats())
                    .fold((0, 0, 0), |(m, t, v), s| {
                        (m + s.meshes, t + s.triangles, v + s.vertices)
                    });
                if meshes.0 > 0 {
                    ui.label("Meshes");
                    ui.label(format_count(meshes.0));
                    ui.end_row();
                    ui.label("Triangles");
                    ui.label(format_count(meshes.1));
                    ui.end_row();
                    ui.label("Vertices");
                    ui.label(format_count(meshes.2));
                    ui.end_row();
                }
            });
            ui.separator();
        }
        self.view_settings_ui(ui, false);
    }

    fn history_tab(&mut self, ui: &mut egui::Ui) {
        let done: Vec<String> = self.history.done_names().map(str::to_owned).collect();
        let undone: Vec<String> = self.history.undone_names().map(str::to_owned).collect();
        let why_not = self.why_no_edit();
        // Clicking an entry undoes or redoes up to and including it.
        let mut target: Option<isize> = None;
        let list = ui.add_enabled_ui(why_not.is_none(), |ui| {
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
        if let Some(why) = why_not {
            list.response.on_disabled_hover_text(why);
        }

        match target {
            Some(steps) if steps < 0 => (0..-steps).for_each(|_| self.undo_document()),
            Some(steps) => (0..steps).for_each(|_| self.redo_document()),
            None => {}
        }
    }

    /// Draws the plugin panel `title`, in its tab or its dialog.
    pub(super) fn plugin_panel_tab(&mut self, ui: &mut egui::Ui, title: &str) {
        let camera = self.camera_focus();
        let busy = self.pending_selection.is_some();
        let (Some(doc), Some(target)) = (&self.document, self.frame_target) else {
            ui.label(egui::RichText::new("Open a file to edit.").weak());
            return;
        };
        let mut ctx = editor_context!(self, doc, target, camera, busy, &mut self.frame_actions);
        let Some(panel) = self
            .registry
            .panels_mut()
            .iter_mut()
            .find(|p| p.title() == title)
        else {
            ui.label(egui::RichText::new("This panel's plugin is not loaded.").weak());
            return;
        };
        panel.ui(ui, &mut ctx);
    }
}
