//! The welcome screen, which the viewport shows until a file is open: the
//! logo, how to open a file, the files it can read, the files opened lately
//! (natively), where to find commands, and the version with what's new in
//! it. Also File → Open Recent.

use eframe::egui;
use gw_plugin_api::icons;

use super::about::VERSION;
use super::shortcuts::OPEN;
use super::{GausswerkApp, palette};

/// How many files File → Open Recent and the welcome screen list.
const RECENT_FILES: usize = 8;
/// The welcome screen's column width, at most.
const WIDTH: f32 = 380.0;

/// The logo's size in a viewport of `height` points: a few fixed sizes,
/// so that resizing the window doesn't draw it again each frame, and none
/// where it would push the buttons out of sight.
fn logo_size(height: f32) -> Option<f32> {
    match height {
        h if h >= 720.0 => Some(128.0),
        h if h >= 600.0 => Some(96.0),
        h if h >= 480.0 => Some(64.0),
        _ => None,
    }
}

/// What the welcome screen keeps.
#[derive(Default)]
pub(super) struct Welcome {
    /// Files opened and projects saved, most recent first, for the welcome
    /// screen and File → Open Recent (natively).
    pub(super) recent_files: Vec<std::path::PathBuf>,
    /// The logo, drawn for a size in pixels.
    logo: Option<(u32, egui::TextureHandle)>,
}

impl GausswerkApp {
    /// Puts `path` first in the recent files.
    pub(super) fn remember_file(&mut self, path: std::path::PathBuf) {
        self.welcome.recent_files.retain(|p| *p != path);
        self.welcome.recent_files.insert(0, path);
        self.welcome.recent_files.truncate(RECENT_FILES);
    }

    /// File → Open Recent.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn open_recent_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let any = !self.welcome.recent_files.is_empty();
        ui.add_enabled_ui(any, |ui| {
            ui.menu_button("Open Recent", |ui| {
                // Cloned: opening one changes the list.
                for path in self.welcome.recent_files.clone() {
                    if ui
                        .button(file_name(&path))
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        ui.close();
                        self.open_recent(ctx, path);
                    }
                }
                ui.separator();
                if ui.button("Clear List").clicked() {
                    ui.close();
                    self.welcome.recent_files.clear();
                }
            });
        })
        .response
        .on_disabled_hover_text("No files opened yet.");
    }

    /// There are no paths to files in a browser.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn open_recent_menu(&mut self, _ui: &mut egui::Ui, _ctx: &egui::Context) {}

    #[cfg(not(target_arch = "wasm32"))]
    fn open_recent(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        if path.exists() {
            self.loader
                .load_path(ctx, path, crate::loader::LoadMode::Open);
        } else {
            self.notify(
                super::Notice::Error,
                format!("{} is no longer there", path.display()),
            );
            self.welcome.recent_files.retain(|p| *p != path);
        }
    }

    /// Draws the welcome screen in the viewport's `rect`.
    pub(super) fn welcome(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let ctx = ui.ctx().clone();
        let width = WIDTH.min(rect.width() - 32.0).max(120.0);
        // A column in the middle, a little above center.
        let top = rect.top() + (rect.height() * 0.1).max(16.0);
        let column = egui::Rect::from_min_max(
            egui::pos2(rect.center().x - width / 2.0, top),
            egui::pos2(rect.center().x + width / 2.0, rect.bottom()),
        );
        let mut ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(column)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        ui.set_clip_rect(rect);
        let ui = &mut ui;

        ui.vertical_centered(|ui| {
            if let Some(size) = logo_size(rect.height()) {
                self.logo(ui, size);
                ui.add_space(10.0);
            }
            ui.label(egui::RichText::new("Gausswerk").size(28.0).strong());
            ui.label(egui::RichText::new("View, clean up and edit Gaussian splats.").weak());
        });
        ui.add_space(22.0);

        if self.loader.is_loading() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading…");
            });
            ui.add_space(8.0);
        }
        let open = egui::Button::new(
            egui::RichText::new(format!("{}  Open a File…", icons::FOLDER_OPEN)).size(15.0),
        )
        .shortcut_text(ctx.format_shortcut(&OPEN))
        .min_size(egui::vec2(width, 34.0));
        if ui
            .add(open)
            .on_hover_text("A splat file, a mesh or a project.")
            .clicked()
        {
            self.loader.open_dialog(&ctx, crate::loader::LoadMode::Open);
        }
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Or drop one onto the window.").weak());
        ui.add_space(8.0);
        self.readable_formats(ui);
        self.recent_list(ui, &ctx, width);

        ui.add_space(18.0);
        let search = egui::Button::new(format!("{}  Search commands", icons::MAGNIFYING_GLASS))
            .shortcut_text(ctx.format_shortcut(&palette::shortcut()))
            .min_size(egui::vec2(width, 0.0));
        if ui
            .add(search)
            .on_hover_text("Find any command, tool or panel by name.")
            .clicked()
        {
            self.palette.open();
        }
        let controls = egui::Button::new(format!("{}  Controls", icons::KEYBOARD))
            .shortcut_text("F1")
            .min_size(egui::vec2(width, 0.0));
        if ui
            .add(controls)
            .on_hover_text("How to move the camera, and the keys.")
            .clicked()
        {
            self.windows.controls = true;
        }

        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            let text = egui::RichText::new(format!("Version {VERSION} · What's new"))
                .color(ui.visuals().weak_text_color());
            let url = format!("{}/releases/tag/v{VERSION}", env!("CARGO_PKG_REPOSITORY"));
            ui.add(egui::Hyperlink::from_label_and_url(text, url).open_in_new_tab(true))
                .on_hover_text("This version's release notes, in the browser.");
        });
    }

    /// The logo, `size` points across: the icon's ball of splats without
    /// its square, which would look like an app icon set on the page.
    fn logo(&mut self, ui: &mut egui::Ui, size: f32) {
        let pixels = (size * ui.ctx().pixels_per_point()).round() as u32;
        let texture = match &self.welcome.logo {
            Some((drawn, texture)) if *drawn == pixels => texture,
            _ => {
                let ([w, h], rgba) = crate::icon::ball_rgba(pixels);
                let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                let texture =
                    ui.ctx()
                        .load_texture("welcome logo", image, egui::TextureOptions::LINEAR);
                &self.welcome.logo.insert((pixels, texture)).1
            }
        };
        let [w, h] = texture.size().map(|s| s as f32);
        let scale = size / w.max(h);
        ui.add(
            egui::Image::new((texture.id(), egui::vec2(w, h) * scale)).alt_text("Gausswerk logo"),
        );
    }

    /// The file types it opens, by kind.
    fn readable_formats(&mut self, ui: &mut egui::Ui) {
        // Each list deduplicated: several formats can share an extension.
        let list = |extensions: Vec<&str>| {
            let mut list: Vec<String> = Vec::new();
            for e in extensions {
                let e = format!(".{e}");
                if !list.contains(&e) {
                    list.push(e);
                }
            }
            list.join(" ")
        };
        let r = &self.registry;
        let kinds = [
            (
                "Splats",
                list(
                    r.formats()
                        .iter()
                        .filter(|f| f.can_read())
                        .flat_map(|f| f.extensions().to_vec())
                        .collect(),
                ),
            ),
            (
                "Meshes",
                list(
                    r.mesh_formats()
                        .iter()
                        .filter(|f| f.can_read())
                        .flat_map(|f| f.extensions().to_vec())
                        .collect(),
                ),
            ),
            (
                "Projects",
                list(
                    r.project_formats()
                        .iter()
                        .filter(|f| f.can_read())
                        .flat_map(|f| f.extensions().to_vec())
                        .collect(),
                ),
            ),
        ];
        egui::Grid::new("welcome formats")
            .num_columns(2)
            .spacing([12.0, 2.0])
            .show(ui, |ui| {
                for (kind, extensions) in kinds {
                    if extensions.is_empty() {
                        continue;
                    }
                    ui.label(egui::RichText::new(kind).weak());
                    ui.add(egui::Label::new(egui::RichText::new(extensions).weak()).wrap());
                    ui.end_row();
                }
            });
    }

    /// The recent files, to open with a click.
    #[cfg(not(target_arch = "wasm32"))]
    fn recent_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, width: f32) {
        if self.welcome.recent_files.is_empty() {
            return;
        }
        ui.add_space(18.0);
        ui.label(egui::RichText::new("Recent").strong());
        ui.add_space(2.0);
        let mut open = None;
        for path in &self.welcome.recent_files {
            let folder = path
                .parent()
                .and_then(|p| p.file_name())
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            let button = egui::Button::new(file_name(path))
                .shortcut_text(folder)
                .frame(false)
                .min_size(egui::vec2(width, 0.0));
            if ui
                .add(button)
                .on_hover_text(path.display().to_string())
                .clicked()
            {
                open = Some(path.clone());
            }
        }
        if let Some(path) = open {
            self.open_recent(ctx, path);
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn recent_list(&mut self, _ui: &mut egui::Ui, _ctx: &egui::Context, _width: f32) {}
}

/// The file's name, or the whole path if it has none.
#[cfg(not(target_arch = "wasm32"))]
fn file_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}
