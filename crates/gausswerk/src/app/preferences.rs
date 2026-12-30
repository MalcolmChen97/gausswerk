//! The Preferences window (Edit → Preferences, Ctrl+,): how the app looks
//! and how the camera moves.

use eframe::egui::{self, RichText};
use gw_plugin_kit::widgets;

use super::GausswerkApp;
use crate::theme::{Appearance, Theme};
use crate::viewport::{NavigationSettings, ScrollWith};

impl GausswerkApp {
    pub(super) fn preferences_window(&mut self, ctx: &egui::Context) {
        let mut open = self.windows.preferences;
        egui::Window::new("Preferences")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(RichText::new("Theme").strong());
                ui.horizontal(|ui| {
                    for theme in Theme::ALL {
                        let chosen = self.appearance.theme == theme;
                        if ui.radio(chosen, theme.label()).clicked() {
                            self.appearance.set_theme(ui.ctx(), theme);
                        }
                    }
                });
                self.card_opacity_ui(ui);
                self.selection_color_ui(ui);
                ui.separator();
                ui.label(RichText::new("Navigation").strong());
                self.navigation_ui(ui);
            });
        self.windows.preferences = open;
    }

    /// How see-through the Floating theme's cards are.
    fn card_opacity_ui(&mut self, ui: &mut egui::Ui) {
        let floating = self.appearance.theme.floating();
        let (least, most) = Appearance::CARD_OPACITIES.into_inner();
        let mut percent = self.appearance.card_opacity() * 100.0;
        let slider = egui::Slider::new(&mut percent, least * 100.0..=most * 100.0)
            .fixed_decimals(0)
            .suffix(" %")
            .text("Panel opacity");
        let why_not = (!floating).then_some("Only the Floating theme's panels are see-through.");
        if widgets::add_unless(ui, why_not, slider)
            .on_hover_text("How much of the scene shows through the panels over it.")
            .changed()
        {
            self.appearance.set_card_opacity(percent / 100.0);
            self.appearance.apply_style(ui.ctx());
        }
    }

    /// What color shows the selection: the theme's, or one of the user's own.
    fn selection_color_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let shown = self.appearance.selection_color();
            let mut rgb = [shown.r(), shown.g(), shown.b()];
            let button = ui.color_edit_button_srgb(&mut rgb);
            if button.changed() {
                let [r, g, b] = rgb;
                let color = egui::Color32::from_rgb(r, g, b);
                self.appearance.set_own_selection_color(Some(color));
            }
            let label = ui.label("Selection color");
            button.labelled_by(label.id).on_hover_text(
                "What's selected in the viewport is shown in this color, in every theme.",
            );
            if self.appearance.own_selection_color().is_some()
                && widgets::reset_button(ui, "Reset Selection color", "the theme's color").clicked()
            {
                self.appearance.set_own_selection_color(None);
            }
        });
    }

    /// How fast the camera moves and turns, and how it follows the mouse.
    fn navigation_ui(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::Slider::new(&mut self.camera.fly_speed, 0.01..=100.0)
                .logarithmic(true)
                .text("Fly speed"),
        );
        let walk = &mut self.walk.settings;
        ui.add(
            egui::Slider::new(&mut walk.eye_height, 0.3..=3.0)
                .suffix(" m")
                .text("Eye height"),
        );
        ui.separator();
        let detects = self.navigation.scroll.detects();
        let nav = &mut self.navigation.settings;
        ui.horizontal(|ui| {
            ui.label("Scroll with");
            // Automatic is offered where it can tell; elsewhere it's a mouse.
            let chosen = match nav.scroll_with {
                ScrollWith::Automatic if !detects => ScrollWith::Mouse,
                with => with,
            };
            let automatic = detects.then_some(ScrollWith::Automatic);
            for with in automatic
                .into_iter()
                .chain([ScrollWith::Mouse, ScrollWith::Trackpad])
            {
                if ui
                    .radio(chosen == with, with.label())
                    .on_hover_text(with.help())
                    .clicked()
                {
                    nav.scroll_with = with;
                }
            }
        });
        let speeds = NavigationSettings::MIN_SPEED..=NavigationSettings::MAX_SPEED;
        ui.add(
            egui::Slider::new(&mut nav.look_speed, speeds.clone())
                .logarithmic(true)
                .suffix("×")
                .text("Look speed"),
        )
        .on_hover_text("How fast right-drag turns the view (flying and walking).");
        ui.add(
            egui::Slider::new(&mut nav.orbit_speed, speeds.clone())
                .logarithmic(true)
                .suffix("×")
                .text("Orbit speed"),
        )
        .on_hover_text(
            "How fast middle-drag (or Alt + left drag, or two fingers on a trackpad) orbits.",
        );
        ui.add(
            egui::Slider::new(&mut nav.zoom_speed, speeds)
                .logarithmic(true)
                .suffix("×")
                .text("Zoom speed"),
        )
        .on_hover_text("How fast the wheel, a pinch and Ctrl + middle drag zoom.");
        ui.checkbox(&mut nav.zoom_to_cursor, "Zoom to the cursor")
            .on_hover_text(
                "The wheel, a pinch and Ctrl + middle drag zoom towards what's under the \
                 cursor, and the point the view orbits around moves along. Off: they zoom \
                 towards that point.",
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
