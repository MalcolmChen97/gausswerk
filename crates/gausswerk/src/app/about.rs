//! The About window (Help → About Gausswerk): the version, and where to
//! find more.

use eframe::egui;

use super::GausswerkApp;

/// Which of the app's windows are open.
#[derive(Default)]
pub(super) struct HelpWindows {
    /// Preferences (Edit → Preferences, Ctrl+,).
    pub(super) preferences: bool,
    /// Controls (Help → Controls, F1).
    pub(super) controls: bool,
    /// Whether Controls was shown last frame, and how many times it has
    /// opened: each opening is a new window, centered and sized afresh.
    pub(super) controls_shown: bool,
    pub(super) controls_opened: u32,
    /// About Gausswerk.
    pub(super) about: bool,
    /// Licenses.
    pub(super) licenses: bool,
    /// Plugins.
    pub(super) plugins: bool,
    /// Messages: the errors said.
    pub(super) messages: bool,
}

/// This build's version, from the workspace manifest (`Cargo.toml`), which
/// a release tag must match.
pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The window title's last part: the name and version.
pub(super) fn app_title() -> String {
    format!("Gausswerk {VERSION}")
}

impl GausswerkApp {
    pub(super) fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.windows.about;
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
                    .on_hover_text("For a bug report.")
                    .clicked()
                {
                    ui.ctx().copy_text(format!(
                        "Gausswerk {VERSION} ({}, {})",
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    ));
                }
            });
        self.windows.about = open && !licenses;
        if licenses {
            self.windows.licenses = true;
        }
    }
}
