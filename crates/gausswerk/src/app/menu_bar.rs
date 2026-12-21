//! The top bar: the menus (File, Edit, View, Help) with the plugins' items
//! in theirs; undo and redo with the history, and the file's name; at the
//! right what's being saved or loaded, the running job and the command
//! search. Also the View menu's render and camera options.

use eframe::egui;
use gw_plugin_api::{Menu, icons};
use gw_plugin_kit::widgets;
use gw_render::{Projection, UpAxis};

use super::column::{self, Page};
use super::commands::AppCommand;
use super::{GausswerkApp, MAX_FOV_DEGREES, MIN_FOV_DEGREES, palette, panel_infos};

/// Below this width the menus fold into ☰, which leaves the rest of the bar
/// its room.
const FOLD_MENUS_BELOW: f32 = 640.0;

impl GausswerkApp {
    /// The top bar. At the left the menus, and with a scene open undo and
    /// redo with the history, and the file's name with its unsaved dot; at
    /// the right what's being saved or loaded, the running job and the
    /// command search.
    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::MenuBar::new().ui(ui, |ui| {
            // The right end first, so the file's name knows its room.
            let row = ui.available_rect_before_wrap();
            let mut right = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            self.search_button(&mut right, ctx);
            self.job_pill(&mut right);
            self.saves_and_loads(&mut right);
            let right_end = right.min_rect().left();
            if row.width() < FOLD_MENUS_BELOW {
                ui.menu_button(icons::LIST, |ui| self.menus(ui, ctx))
                    .response
                    .on_hover_text("Menu");
            } else {
                self.menus(ui, ctx);
            }
            if self.session.document().is_some() {
                ui.separator();
                self.undo_redo_buttons(ui);
                let dot = if self.session.has_unsaved_changes() {
                    " •"
                } else {
                    ""
                };
                let room = right_end - ui.cursor().left() - ui.spacing().item_spacing.x * 2.0;
                ui.scope(|ui| {
                    ui.set_max_width(room.max(0.0));
                    ui.add(
                        egui::Label::new(format!("{}{dot}", self.project.file_name))
                            .truncate()
                            .selectable(false),
                    );
                });
            }
        });
    }

    /// File, Edit, View and Help: in the bar, or as submenus of ☰.
    fn menus(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.menu_button("File", |ui| self.file_menu(ui, ctx));
        ui.menu_button("Edit", |ui| self.edit_menu(ui));
        ui.menu_button("View", |ui| self.view_menu(ui));
        ui.menu_button("Help", |ui| self.help_menu(ui, ctx));
    }

    /// Undo and Redo as icon buttons, with the history in a menu between
    /// them: clicking a step goes back (or forward) to it.
    fn undo_redo_buttons(&mut self, ui: &mut egui::Ui) {
        let why_not = self.why_no_edit();
        let why_no = |name: Option<&str>, nothing: &str| {
            why_not
                .clone()
                .or_else(|| name.is_none().then(|| nothing.to_owned()))
        };
        let undo_name = self.session.history().undo_name().map(str::to_owned);
        let redo_name = self.session.history().redo_name().map(str::to_owned);
        let hint = |verb: &str, name: Option<&str>, keys: &str| match name {
            Some(name) => format!("{verb} {name} · {keys}"),
            None => format!("{verb} · {keys}"),
        };
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let why = why_no(undo_name.as_deref(), "There's nothing to undo.");
            if widgets::add_unless(
                ui,
                why.as_deref(),
                egui::Button::new(icons::ARROW_COUNTER_CLOCKWISE),
            )
            .on_hover_text(hint("Undo", undo_name.as_deref(), "Ctrl+Z"))
            .clicked()
            {
                self.undo();
            }
            ui.menu_button(egui::RichText::new(icons::CARET_DOWN).small(), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        if self.history_list(ui) {
                            ui.close();
                        }
                    });
            })
            .response
            .on_hover_text("History");
        });
        let why = why_no(redo_name.as_deref(), "There's nothing to redo.");
        if widgets::add_unless(
            ui,
            why.as_deref(),
            egui::Button::new(icons::ARROW_CLOCKWISE),
        )
        .on_hover_text(hint("Redo", redo_name.as_deref(), "Ctrl+Y"))
        .clicked()
        {
            self.redo();
        }
    }

    /// Where to look when you don't know where to look. (In a right-to-left
    /// layout.)
    fn search_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let keys = ctx.format_shortcut(&palette::shortcut());
        let search = egui::Button::new(format!("{}  Search commands", icons::MAGNIFYING_GLASS))
            .shortcut_text(egui::RichText::new(keys).weak());
        if ui
            .add(search)
            .on_hover_text("Find any command, tool or panel by name.")
            .clicked()
        {
            self.palette.open();
        }
    }

    /// The running job as a pill: its name, its progress and a button to
    /// cancel it, unless it's the open command's, which shows it in its
    /// header. (In a right-to-left layout: drawn from its right end.)
    fn job_pill(&mut self, ui: &mut egui::Ui) {
        if self.command_running() {
            return;
        }
        let Some((name, handle)) = self.jobs.running() else {
            return;
        };
        // A card, filled like a button so it stands out from the bar.
        let visuals = ui.visuals();
        let accent = visuals.selection.bg_fill;
        egui::Frame::new()
            .fill(visuals.widgets.inactive.bg_fill)
            .stroke(visuals.window_stroke)
            .corner_radius(egui::CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(8, 0))
            .show(ui, |ui| {
                if ui.small_button("Cancel").clicked() {
                    handle.cancel();
                }
                ui.add(
                    egui::ProgressBar::new(handle.fraction())
                        .desired_width(120.0)
                        .desired_height(12.0)
                        .fill(accent)
                        .show_percentage()
                        .animate(true),
                );
                ui.label(format!("{name}…"));
            });
    }

    /// Files being written, in the accent color (quitting waits for them),
    /// and files loading, each with a spinner. (In a right-to-left layout.)
    fn saves_and_loads(&mut self, ui: &mut egui::Ui) {
        if self.loader.is_loading() {
            ui.label("Loading…");
            ui.spinner();
        }
        if !self.loader.saves().is_empty() {
            let labels: Vec<String> = self
                .loader
                .saves()
                .iter()
                .map(super::project::saving_label)
                .collect();
            let color = ui.visuals().selection.stroke.color;
            ui.label(egui::RichText::new(labels.join(", ")).strong().color(color));
            ui.spinner();
        }
    }

    /// The Edit menu: undo and redo, the history, the plugins' items, and
    /// Preferences.
    fn edit_menu(&mut self, ui: &mut egui::Ui) {
        self.undo_redo_items(ui);
        let open = self.command_panel.page() == Some(&Page::History);
        if ui.selectable_label(open, "History").clicked() {
            if open {
                self.command_panel.close_page();
            } else {
                self.show_page(Page::History);
            }
            ui.close();
        }
        // Cut, copy and paste come first (the Clipboard plugin).
        self.menu_items_ui(ui, Menu::Edit);
        ui.separator();
        self.command_entry(ui, AppCommand::Preferences);
    }

    /// The View menu: overlays, the plugins' items (framing, the projection,
    /// standard views), render and camera options, the plugins' pages and
    /// Hide Panels.
    fn view_menu(&mut self, ui: &mut egui::Ui) {
        for command in [
            AppCommand::Grid,
            AppCommand::OriginAxes,
            AppCommand::ViewCube,
        ] {
            self.command_entry(ui, command);
        }
        // Framing, the projection, Mip filter, rings and standard views (the
        // View Menu plugin).
        self.menu_items_ui(ui, Menu::View);
        ui.separator();
        self.view_settings_ui(ui);
        ui.separator();
        let panels = panel_infos(&mut self.registry);
        // The pages besides the history (Edit menu): plugins' panels that
        // are neither commands nor sections.
        for page in column::pages(&panels) {
            if page == Page::History {
                continue;
            }
            let open = self.command_panel.page() == Some(&page);
            if ui.selectable_label(open, page.title(&panels)).clicked() {
                if open {
                    self.command_panel.close_page();
                } else {
                    self.show_page(page);
                }
                ui.close();
            }
        }
        self.command_entry(ui, AppCommand::HidePanels);
    }

    /// The File menu: opening, importing, saving and exporting.
    fn file_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.command_entry(ui, AppCommand::Open);
        self.open_recent_menu(ui, ctx);
        for command in [
            AppCommand::Close,
            AppCommand::Import,
            AppCommand::EnvironmentMap,
        ] {
            self.command_entry(ui, command);
        }
        self.menu_items_ui(ui, Menu::File);
        ui.separator();
        self.command_entry(ui, AppCommand::SaveProject);
        self.command_entry(ui, AppCommand::SaveProjectAs);
        ui.separator();
        ui.label(egui::RichText::new("Save visible splat layers as").weak());
        let splats: Vec<_> = self.splat_writers().collect();
        for i in splats {
            self.command_entry(ui, AppCommand::SaveSplats(i));
        }
        ui.separator();
        ui.label(egui::RichText::new("Save visible mesh layers as").weak())
            .on_hover_text(
                "glTF keeps the node tree, materials and textures; \
                 PLY is one mesh with vertex colors.",
            );
        let meshes: Vec<_> = self.mesh_writers().collect();
        for i in meshes {
            self.command_entry(ui, AppCommand::SaveMeshes(i));
        }
        let scenes: Vec<_> = self.scene_writers().collect();
        if !scenes.is_empty() {
            ui.separator();
            ui.label(egui::RichText::new("Export scene as").weak())
                .on_hover_text(
                    "The whole scene, in another program's format: what it \
                     keeps depends on the format. Save Project keeps everything.",
                );
        }
        for i in scenes {
            self.command_entry(ui, AppCommand::ExportScene(i));
        }
    }

    /// The Help menu: the command palette and the Help windows.
    fn help_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let find = egui::Button::new("Find a Command…")
            .shortcut_text(ctx.format_shortcut(&palette::shortcut()));
        if ui.add(find).clicked() {
            self.palette.open();
            ui.close();
        }
        for command in [
            AppCommand::Controls,
            AppCommand::Messages,
            AppCommand::Plugins,
            AppCommand::Licenses,
        ] {
            self.command_entry(ui, command);
        }
        ui.separator();
        self.command_entry(ui, AppCommand::About);
    }

    /// The View menu's render and camera options (it has items of its own
    /// for the projection and the standard views).
    fn view_settings_ui(&mut self, ui: &mut egui::Ui) {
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
        ui.separator();
        // A submenu, not a combo box: a combo box's list is a popup of its
        // own, and clicking in it counts as a click outside the menu, which
        // closes both before the choice lands.
        ui.menu_button(format!("Up axis: {}", self.camera.up.label()), |ui| {
            for axis in UpAxis::ALL {
                ui.radio_value(&mut self.camera.up, axis, axis.label());
            }
        });
        ui.add(
            egui::Slider::new(&mut self.session.shared.view_settings.max_sh_degree, 0..=3)
                .text("SH degree"),
        )
        .on_hover_text("Spherical-harmonic degree: view-dependent color detail.");
        ui.checkbox(
            &mut self.session.shared.view_settings.tint_locked,
            "Tint locked splats",
        )
        .on_hover_text("Show locked splats grayed out and tinted blue.");
    }
}
