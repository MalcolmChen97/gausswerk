//! UI theme presets.

use eframe::egui::{self, Color32, Stroke, Visuals};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Theme {
    /// Neutral dark grays, like most 3D tools.
    #[default]
    Graphite,
    /// egui's own dark theme.
    Dark,
    /// Deep blue-black with a cyan accent.
    Midnight,
    /// Warm dark browns with an orange accent.
    Ember,
    Light,
}

impl Theme {
    pub const ALL: [Theme; 5] = [
        Self::Graphite,
        Self::Dark,
        Self::Midnight,
        Self::Ember,
        Self::Light,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Graphite => "Graphite",
            Self::Dark => "Dark",
            Self::Midnight => "Midnight",
            Self::Ember => "Ember",
            Self::Light => "Light",
        }
    }

    pub fn apply(self, ctx: &egui::Context) {
        let theme = if self == Self::Light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        };
        ctx.set_theme(theme);
        ctx.set_visuals(self.visuals());
        ctx.style_mut_of(theme, |style| {
            // A little denser than egui's defaults, as in most desktop editors.
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(6.0, 2.0);
            style.spacing.interact_size.y = 18.0;
        });
    }

    fn visuals(self) -> Visuals {
        // (window/panel, faint, extreme/input, widget fill, hover, accent)
        let (base, faint, extreme, widget, hover, accent) = match self {
            Self::Dark => return Visuals::dark(),
            Self::Light => return Visuals::light(),
            Self::Graphite => (
                Color32::from_gray(43),
                Color32::from_gray(50),
                Color32::from_gray(29),
                Color32::from_gray(60),
                Color32::from_gray(72),
                Color32::from_rgb(78, 140, 220),
            ),
            Self::Midnight => (
                Color32::from_rgb(22, 26, 36),
                Color32::from_rgb(28, 33, 45),
                Color32::from_rgb(13, 16, 23),
                Color32::from_rgb(36, 43, 58),
                Color32::from_rgb(48, 57, 76),
                Color32::from_rgb(64, 196, 220),
            ),
            Self::Ember => (
                Color32::from_rgb(38, 32, 29),
                Color32::from_rgb(45, 38, 34),
                Color32::from_rgb(24, 20, 18),
                Color32::from_rgb(58, 48, 42),
                Color32::from_rgb(72, 60, 52),
                Color32::from_rgb(232, 132, 54),
            ),
        };
        let mut v = Visuals::dark();
        v.panel_fill = base;
        v.window_fill = base;
        v.faint_bg_color = faint;
        v.extreme_bg_color = extreme;
        v.code_bg_color = extreme;
        v.window_stroke = Stroke::new(1.0, extreme);
        v.hyperlink_color = accent;
        v.selection.bg_fill = accent.gamma_multiply(0.6);
        v.selection.stroke = Stroke::new(1.0, accent);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = base;
        w.noninteractive.weak_bg_fill = base;
        w.noninteractive.bg_stroke = Stroke::new(1.0, extreme);
        w.inactive.bg_fill = widget;
        w.inactive.weak_bg_fill = widget;
        w.hovered.bg_fill = hover;
        w.hovered.weak_bg_fill = hover;
        w.hovered.bg_stroke = Stroke::new(1.0, accent.gamma_multiply(0.7));
        w.active.bg_fill = accent.gamma_multiply(0.8);
        w.active.weak_bg_fill = accent.gamma_multiply(0.8);
        w.open.bg_fill = widget;
        w.open.weak_bg_fill = widget;
        v
    }
}
