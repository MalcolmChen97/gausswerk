//! The menu bar (File, Edit, View, Splats, Window, Help), with the plugins'
//! items in their menus, and the render and camera options shared by the
//! View menu and the Scene panel.

use eframe::egui;
use gw_plugin_api::{CameraMove, Menu, PanelCategory};
use gw_plugin_kit::widgets;
use gw_render::{Projection, UpAxis};

use super::dock::Tab;
use super::{
    GausswerkApp, HIDE_PANELS, MAX_FOV_DEGREES, MIN_FOV_DEGREES, OPEN, SAVE_PROJECT,
    SAVE_PROJECT_AS, dock, palette, panel_infos,
};
use crate::loader::LoadMode;
use crate::theme::Theme;
use crate::viewport::NavigationSettings;
use crate::walk::WalkSettings;

impl GausswerkApp {
    #[expect(
        clippy::too_many_lines,
        reason = "the menu bar's menus one after another, flat; a function per menu would split it"
    )]
    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                let open = egui::Button::new("Open…").shortcut_text(ctx.format_shortcut(&OPEN));
                if ui.add(open).on_hover_text("Replace the scene").clicked() {
                    ui.close();
                    self.loader.open_dialog(ctx, LoadMode::Open);
                }
                self.open_recent_menu(ui, ctx);
                let has_doc = self.document.is_some();
                let no_doc = (!has_doc).then_some("Open a file first.");
                if widgets::add_unless(ui, no_doc, egui::Button::new("Import…"))
                    .on_hover_text("Add a file to the scene as a new layer")
                    .clicked()
                {
                    ui.close();
                    self.loader.open_dialog(ctx, LoadMode::Import);
                }
                if ui
                    .button("Environment map…")
                    .on_hover_text("Light meshes with an HDRI (.hdr, .exr)")
                    .clicked()
                {
                    ui.close();
                    self.loader.open_dialog(ctx, LoadMode::Environment);
                }
                self.menu_items_ui(ui, Menu::File);
                ui.separator();
                ui.add_enabled_ui(has_doc, |ui| {
                    let save = egui::Button::new("Save Project")
                        .shortcut_text(ctx.format_shortcut(&SAVE_PROJECT));
                    if ui
                        .add(save)
                        .on_hover_text(
                            "Save all layers, splat states, camera and lighting as a \
                             .gwproj file, to carry on later",
                        )
                        .clicked()
                    {
                        ui.close();
                        self.save_project(ctx, false);
                    }
                    let save_as = egui::Button::new("Save Project As…")
                        .shortcut_text(ctx.format_shortcut(&SAVE_PROJECT_AS));
                    if ui.add(save_as).clicked() {
                        ui.close();
                        self.save_project(ctx, true);
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Save visible splat layers as").weak());
                    let writers: Vec<_> = self
                        .registry
                        .formats()
                        .iter()
                        .filter(|f| f.can_write())
                        .cloned()
                        .collect();
                    for format in writers {
                        let label = format!("{}…", format.name());
                        if ui.button(label).clicked() {
                            ui.close();
                            self.save_as(ctx, format);
                        }
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Save visible mesh layers as").weak())
                        .on_hover_text(
                            "glTF keeps the node tree, materials and textures; \
                             PLY is one mesh with vertex colors.",
                        );
                    let mesh_writers: Vec<_> = self
                        .registry
                        .mesh_formats()
                        .iter()
                        .filter(|f| f.can_write())
                        .cloned()
                        .collect();
                    for format in mesh_writers {
                        let label = format!("{}…", format.name());
                        if ui.button(label).clicked() {
                            ui.close();
                            self.save_mesh_as(ctx, format);
                        }
                    }
                    // Plugins' project formats; Save Project writes Gausswerk's.
                    let scene_writers: Vec<_> = self
                        .registry
                        .project_formats()
                        .iter()
                        .filter(|f| f.can_write() && !crate::loader::is_native(&***f))
                        .cloned()
                        .collect();
                    if !scene_writers.is_empty() {
                        ui.separator();
                        ui.label(egui::RichText::new("Export scene as").weak())
                            .on_hover_text(
                                "The whole scene, in another program's format: what it \
                                 keeps depends on the format. Save Project keeps everything.",
                            );
                    }
                    for format in scene_writers {
                        let label = format!("{}…", format.name());
                        if ui.button(label).clicked() {
                            ui.close();
                            self.export_scene(ctx, format);
                        }
                    }
                })
                .response
                .on_disabled_hover_text("Open a file first.");
            });
            ui.menu_button("Edit", |ui| {
                self.undo_redo_items(ui);
                // Cut, copy and paste come first (the Clipboard plugin).
                self.menu_items_ui(ui, Menu::Edit);
            });
            ui.menu_button("View", |ui| {
                // Also at the right end of the viewport's options bar.
                let view = &mut self.shared.view_settings;
                ui.checkbox(&mut view.grid, "Grid");
                ui.checkbox(&mut view.origin_axes, "Origin axes");
                ui.checkbox(&mut view.view_cube, "View cube");
                // Framing, the projection, Mip filter, rings and standard
                // views (the View Menu plugin).
                self.menu_items_ui(ui, Menu::View);
                ui.separator();
                self.view_settings_ui(ui, true);
            });
            let panels = panel_infos(&mut self.registry);
            // The dialogs, and any panels that make or process splats.
            ui.menu_button("Splats", |ui| {
                for category in PanelCategory::ALL {
                    let operation =
                        matches!(category, PanelCategory::Generate | PanelCategory::Process);
                    let listed: Vec<_> = panels
                        .iter()
                        .filter(|p| p.category == category && (p.dialog || operation))
                        .collect();
                    if listed.is_empty() {
                        continue;
                    }
                    ui.label(egui::RichText::new(category.label()).weak());
                    for panel in listed {
                        // The ellipsis: it asks for settings before it runs.
                        let name = if panel.dialog {
                            format!("{}…", panel.title)
                        } else {
                            panel.title.clone()
                        };
                        if ui.button(name).clicked() {
                            self.show_tab(Tab::Panel(panel.title.clone()));
                            ui.close();
                        }
                    }
                }
                self.menu_items_ui(ui, Menu::Splats);
            });
            ui.menu_button("Window", |ui| {
                let tabs = dock::closable_tabs(&panels);
                for category in PanelCategory::ALL {
                    let in_category = tabs
                        .iter()
                        .filter(|t| t.category(&panels) == Some(category));
                    for (i, tab) in in_category.enumerate() {
                        if i == 0 {
                            ui.label(egui::RichText::new(category.label()).weak());
                        }
                        let path = self.dock.find_tab(tab);
                        let mut open = path.is_some();
                        if ui.checkbox(&mut open, tab.title()).changed() {
                            match path {
                                Some(path) => {
                                    self.dock.remove_tab(path);
                                }
                                None => dock::show_tab(&mut self.dock, tab.clone(), &panels),
                            }
                        }
                    }
                }
                ui.separator();
                if ui
                    .button("Reset layout")
                    .on_hover_text("Put the workspace's layout back as it was")
                    .clicked()
                {
                    self.reset_layout();
                    ui.close();
                }
                if ui
                    .button("New Workspace")
                    .on_hover_text("A workspace with this layout, to change as you like")
                    .clicked()
                {
                    self.new_workspace();
                    ui.close();
                }
                let hide = egui::Button::new(if self.panels_hidden {
                    "Show Panels"
                } else {
                    "Hide Panels"
                })
                .shortcut_text(ctx.format_shortcut(&HIDE_PANELS));
                if ui
                    .add(hide)
                    .on_hover_text("Leave only the viewport, or bring the panels back")
                    .clicked()
                {
                    self.toggle_panels(ctx);
                    ui.close();
                }
                ui.separator();
                ui.menu_button("Theme", |ui| {
                    for theme in Theme::ALL {
                        if ui.radio(self.theme == theme, theme.label()).clicked() {
                            self.theme = theme;
                            theme.apply(ui.ctx());
                            ui.close();
                        }
                    }
                });
            });
            ui.menu_button("Help", |ui| {
                let find = egui::Button::new("Find a Command…")
                    .shortcut_text(ctx.format_shortcut(&palette::shortcut()));
                if ui.add(find).clicked() {
                    self.palette.open();
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Controls").shortcut_text("F1"))
                    .clicked()
                {
                    self.windows.controls = true;
                    ui.close();
                }
                if ui
                    .button("Plugins")
                    .on_hover_text("The plugins in this build and what they add")
                    .clicked()
                {
                    self.windows.plugins = true;
                    ui.close();
                }
                if ui.button("Licenses").clicked() {
                    self.windows.licenses = true;
                    ui.close();
                }
                ui.separator();
                if ui.button("About Gausswerk").clicked() {
                    self.windows.about = true;
                    ui.close();
                }
            });
            ui.separator();
            self.workspace_tabs(ui);
            // At the right end: where to look when you don't know where to look.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let keys = ctx.format_shortcut(&palette::shortcut());
                let search = egui::Button::new(format!(
                    "{}  Search commands",
                    gw_plugin_api::icons::MAGNIFYING_GLASS
                ))
                .shortcut_text(egui::RichText::new(keys).weak());
                if ui
                    .add(search)
                    .on_hover_text("Find any command, tool or panel by name")
                    .clicked()
                {
                    self.palette.open();
                }
            });
        });
    }

    /// Render and camera options, shared by the View menu and the Scene panel.
    /// The menu has items of its own for the projection and the standard
    /// views (`in_menu`).
    pub(super) fn view_settings_ui(&mut self, ui: &mut egui::Ui, in_menu: bool) {
        if !in_menu {
            ui.horizontal(|ui| {
                for (projection, label) in [
                    (Projection::Perspective, "Perspective"),
                    (Projection::Orthographic, "Orthographic"),
                ] {
                    ui.selectable_value(&mut self.camera.projection, projection, label)
                        .on_hover_text("Toggle with 5");
                }
            });
        }
        let mut fov = self.camera.fov_y.to_degrees();
        let slider = egui::Slider::new(&mut fov, MIN_FOV_DEGREES..=MAX_FOV_DEGREES)
            .suffix("°")
            .text("Field of view");
        let perspective = self.camera.projection == Projection::Perspective;
        if ui
            .add_enabled(perspective, slider)
            .on_hover_text("Vertical field of view.")
            .on_disabled_hover_text("Only for perspective views. Zoom with the wheel.")
            .changed()
        {
            self.camera.fov_y = fov.to_radians();
        }
        if !in_menu {
            ui.horizontal_wrapped(|ui| {
                for side in gw_plugin_api::StandardView::ALL {
                    if ui
                        .button(side.label())
                        .on_hover_text(ui.ctx().format_shortcut(&side.shortcut()))
                        .clicked()
                    {
                        self.move_camera(CameraMove::Look(side));
                    }
                }
            });
        }
        ui.separator();
        egui::ComboBox::from_label("Up axis")
            .selected_text(self.camera.up.label())
            .show_ui(ui, |ui| {
                for axis in UpAxis::ALL {
                    ui.selectable_value(&mut self.camera.up, axis, axis.label());
                }
            });
        ui.add(
            egui::Slider::new(&mut self.shared.view_settings.max_sh_degree, 0..=3)
                .text("SH degree"),
        )
        .on_hover_text("Spherical-harmonic degree: view-dependent color detail.");
        ui.checkbox(
            &mut self.shared.view_settings.tint_locked,
            "Tint locked splats",
        )
        .on_hover_text("Show locked splats grayed out and tinted blue.");
        ui.add(
            egui::Slider::new(&mut self.camera.fly_speed, 0.01..=100.0)
                .logarithmic(true)
                .text("Fly speed"),
        );
        let units = ui
            .add(
                egui::Slider::new(
                    &mut self.walk_settings.units_per_meter,
                    WalkSettings::MIN_UNITS_PER_METER..=WalkSettings::MAX_UNITS_PER_METER,
                )
                .logarithmic(true)
                .text("Units per meter"),
            )
            .on_hover_text(
                "How many scene units make one meter, for walking (Tab while right-dragging): \
                 it sizes the player, speeds and gravity. Scans have arbitrary units. A larger \
                 value means the scene is smaller in meters, so the player is bigger in it. \
                 Saved with the project; the wheel changes it while walking.",
            );
        // Dragging resizes the player live; the document gets the value
        // (one undo step) once it's let go.
        if units.drag_stopped() || (units.changed() && !units.dragged()) {
            self.commit_units_per_meter();
        }
        let walk = &mut self.walk_settings;
        ui.add(
            egui::Slider::new(&mut walk.eye_height, 0.3..=3.0)
                .suffix(" m")
                .text("Eye height"),
        );
        ui.separator();
        let nav = &mut self.navigation.settings;
        let speeds = NavigationSettings::MIN_SPEED..=NavigationSettings::MAX_SPEED;
        ui.add(
            egui::Slider::new(&mut nav.look_speed, speeds.clone())
                .logarithmic(true)
                .suffix("×")
                .text("Look speed"),
        )
        .on_hover_text("How fast right-drag turns the view (flying and walking).");
        ui.add(
            egui::Slider::new(&mut nav.orbit_speed, speeds)
                .logarithmic(true)
                .suffix("×")
                .text("Orbit speed"),
        )
        .on_hover_text("How fast middle-drag (or Alt + left drag) orbits.");
        ui.checkbox(&mut nav.zoom_to_cursor, "Zoom to the cursor")
            .on_hover_text(
                "The wheel and Ctrl + middle drag zoom towards what's under the cursor, and \
                 the point the view orbits around moves along. Off: they zoom towards that \
                 point.",
            );
        let mut smoothing_ms = nav.look_smoothing * 1000.0;
        if ui
            .add(
                egui::Slider::new(
                    &mut smoothing_ms,
                    0.0..=NavigationSettings::MAX_SMOOTHING * 1000.0,
                )
                .suffix(" ms")
                .text("Look smoothing"),
            )
            .on_hover_text(
                "How long the view lags behind the mouse while looking around. A little \
                 evens out choppy turning; 0 turns it off.",
            )
            .changed()
        {
            nav.look_smoothing = smoothing_ms / 1000.0;
        }
        ui.checkbox(&mut nav.invert_y, "Invert mouse look")
            .on_hover_text("Reverses vertical dragging when flying, walking and orbiting.");
    }
}
