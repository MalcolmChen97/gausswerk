//! The About window (Help → About Gausswerk): the version, and where to
//! find more.

use eframe::egui;

use super::GausswerkApp;

/// This build's version, from the workspace manifest (`Cargo.toml`), which
/// a release tag must match.
pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The window title's last part: the name and version.
pub(super) fn app_title() -> String {
    format!("Gausswerk {VERSION}")
}

impl GausswerkApp {
    pub(super) fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_about;
        let mut licenses = false;
        egui::Window::new("About Gausswerk")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.heading("Gausswerk");
                ui.label(format!("Version {VERSION}"));
                ui.label(
                    "A toolbox for viewing, cleaning up and editing Gaussian splats, \
                     with mesh import.",
                );
                ui.add_space(4.0);
                ui.hyperlink(env!("CARGO_PKG_REPOSITORY"));
                ui.horizontal(|ui| {
                    ui.label("Released under the MIT License.");
                    licenses = ui.link("Licenses…").clicked();
                });
                ui.add_space(4.0);
                if ui
                    .button("Copy version")
                    .on_hover_text("For a bug report")
                    .clicked()
                {
                    ui.ctx().copy_text(format!(
                        "Gausswerk {VERSION} ({}, {})",
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    ));
                }
            });
        self.show_about = open && !licenses;
        if licenses {
            self.show_licenses = true;
        }
    }
}
