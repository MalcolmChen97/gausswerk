//! UI theme presets.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontFamily, Margin, Stroke, Visuals};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Theme {
    /// The default: the viewport fills the window and the panels are
    /// see-through cards over it, with a violet accent and its own fonts
    /// (Manrope, JetBrains Mono). See [`Theme::floating`].
    #[default]
    Floating,
    /// Neutral dark grays, like most 3D tools.
    Graphite,
    /// egui's own dark theme.
    Dark,
    /// Deep blue-black with a cyan accent.
    Midnight,
    /// Warm dark browns with an orange accent.
    Ember,
    Light,
}

/// Manrope and JetBrains Mono, the Floating theme's fonts: variable fonts
/// (one file for every weight), under the SIL Open Font License (their
/// notices are in Help → Licenses).
const MANROPE: &[u8] = include_bytes!("../assets/fonts/Manrope.ttf");
const JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono.ttf");

/// The Floating theme's gap between cards, and around them at the window's
/// edges, in points.
const FLOATING_GAP: i8 = 8;
/// The Floating theme's card corners, in points.
const CARD_RADIUS: u8 = 12;

const MIDNIGHT_ACCENT: Color32 = Color32::from_rgb(64, 196, 220);
const EMBER_ACCENT: Color32 = Color32::from_rgb(232, 132, 54);

/// How the app looks (Preferences): its theme, how see-through the
/// Floating theme's cards are, and what color shows the selection.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Appearance {
    pub(crate) theme: Theme,
    /// How opaque the Floating theme's cards are, in
    /// [`Self::CARD_OPACITIES`]; the other themes' panels are opaque.
    card_opacity: f32,
    /// The user's own color for the selection, in every theme; `None`: the
    /// theme's.
    own_selection_color: Option<Color32>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            card_opacity: 0.8,
            own_selection_color: None,
        }
    }
}

impl Appearance {
    /// The least still reads over a busy scene.
    pub(crate) const CARD_OPACITIES: std::ops::RangeInclusive<f32> = 0.5..=1.0;

    pub(crate) fn card_opacity(&self) -> f32 {
        self.card_opacity
    }

    /// Sets the opacity of the cards, kept in range, without showing it yet
    /// ([`Self::apply`], [`Self::apply_style`]).
    pub(crate) fn set_card_opacity(&mut self, opacity: f32) {
        let (least, most) = (*Self::CARD_OPACITIES.start(), *Self::CARD_OPACITIES.end());
        // Saved state may hold anything; `clamp` keeps a NaN.
        self.card_opacity = if opacity.is_finite() {
            opacity.clamp(least, most)
        } else {
            Self::default().card_opacity
        };
    }

    /// What's selected in the viewport is shown in this color: the user's
    /// own, or the theme's.
    pub(crate) fn selection_color(&self) -> Color32 {
        self.own_selection_color
            .unwrap_or_else(|| self.theme.selection_color())
    }

    /// The user's own color for the selection, if they chose one.
    pub(crate) fn own_selection_color(&self) -> Option<Color32> {
        self.own_selection_color
    }

    /// Shows the selection in the user's own color, `None` for the theme's.
    pub(crate) fn set_own_selection_color(&mut self, color: Option<Color32>) {
        self.own_selection_color = color;
    }

    /// Changes the theme and shows it.
    pub(crate) fn set_theme(&mut self, ctx: &egui::Context, theme: Theme) {
        self.theme = theme;
        self.apply(ctx);
    }

    /// Shows it: the theme's fonts and its style.
    pub(crate) fn apply(&self, ctx: &egui::Context) {
        ctx.set_fonts(self.theme.fonts());
        self.apply_style(ctx);
    }

    /// Shows the colors and spacing alone, which is cheap enough for every
    /// frame of a slider's drag: new fonts lay all text out again.
    pub(crate) fn apply_style(&self, ctx: &egui::Context) {
        self.theme.apply_style(ctx, self.card_opacity);
    }
}

impl Theme {
    /// In the order Preferences lists them, the default first.
    pub(crate) const ALL: [Theme; 6] = [
        Self::Floating,
        Self::Graphite,
        Self::Dark,
        Self::Midnight,
        Self::Ember,
        Self::Light,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Graphite => "Graphite",
            Self::Dark => "Dark",
            Self::Midnight => "Midnight",
            Self::Ember => "Ember",
            Self::Floating => "Floating",
            Self::Light => "Light",
        }
    }

    /// Whether the viewport is drawn under the whole window, the top bar
    /// (a strip across the window's top) and the column (a card) being
    /// see-through over it. The
    /// part of the viewport no panel covers stays the viewport for the
    /// camera, tools and picking.
    pub(crate) fn floating(self) -> bool {
        self == Self::Floating
    }

    fn apply_style(self, ctx: &egui::Context, card_opacity: f32) {
        let theme = if self == Self::Light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        };
        ctx.set_theme(theme);
        ctx.set_visuals(self.visuals(card_opacity));
        let floating = self.floating();
        ctx.style_mut_of(theme, |style| {
            // A little more room between rows and inside buttons than
            // denser editors have, so panels don't read as a wall of
            // widgets; as dense sideways, where the options bar needs room.
            style.spacing.item_spacing = egui::vec2(6.0, 5.0);
            style.spacing.button_padding = egui::vec2(6.0, 3.0);
            style.spacing.interact_size.y = 20.0;
            style.spacing.menu_margin = Margin::same(6);
            style.spacing.window_margin = Margin::same(10);
            // Softer corners than egui's 2 points; windows and menus rounder
            // (the Floating theme's rounder still, like its cards).
            let (widget, window, menu) = if floating { (7, 14, 10) } else { (4, 8, 6) };
            let widgets = &mut style.visuals.widgets;
            for w in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                w.corner_radius = CornerRadius::same(widget);
            }
            style.visuals.window_corner_radius = CornerRadius::same(window);
            style.visuals.menu_corner_radius = CornerRadius::same(menu);
            if floating {
                // Manrope is set a little small for its x-height at egui's
                // 12.5 points.
                for (text_style, font) in style.text_styles.iter_mut() {
                    if matches!(text_style, egui::TextStyle::Body | egui::TextStyle::Button) {
                        font.size = 13.0;
                    }
                }
            }
        });
    }

    /// egui's fonts with the icon font, and the theme's own fonts in front.
    fn fonts(self) -> egui::FontDefinitions {
        let mut fonts = egui::FontDefinitions::default();
        if self.floating() {
            // Variable fonts default to their lightest weight in some
            // files, so the weight is set (`wght` is the weight axis).
            let weight = |font: &'static [u8], wght: f32| {
                Arc::new(FontData::from_static(font).tweak(egui::FontTweak {
                    coords: egui::epaint::text::VariationCoords::new([(b"wght", wght)]),
                    ..Default::default()
                }))
            };
            for (name, data, family) in [
                ("Manrope", weight(MANROPE, 500.0), FontFamily::Proportional),
                (
                    "JetBrains Mono",
                    weight(JETBRAINS_MONO, 450.0),
                    FontFamily::Monospace,
                ),
            ] {
                fonts.font_data.insert(name.to_owned(), data);
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, name.to_owned());
            }
        }
        gw_plugin_api::add_icons(&mut fonts);
        fonts
    }

    /// The column's card: rounded in the Floating theme, square in the
    /// others.
    pub(crate) fn card_frame(self, style: &egui::Style) -> egui::Frame {
        let radius = if self.floating() { CARD_RADIUS } else { 0 };
        egui::Frame::new()
            .fill(style.visuals.panel_fill)
            .corner_radius(CornerRadius::same(radius))
    }

    /// The top bar's frame: in the Floating theme a see-through strip
    /// against the window's top and sides, its content a gap in from them as
    /// the column's card is (a card a gap below the window's top would leave
    /// a sliver of scene above it), else `None` (the panel's own frame).
    pub(crate) fn bar_frame(self, style: &egui::Style) -> Option<egui::Frame> {
        self.floating().then(|| {
            egui::Frame::new()
                .fill(style.visuals.panel_fill)
                .inner_margin(Margin::symmetric(FLOATING_GAP, 4))
        })
    }

    /// What floats over the viewport (its bars and panels): a rounded card
    /// in every theme, outlined in those whose viewport has edges of its own
    /// rather than the Floating theme's backdrop.
    pub(crate) fn float_frame(self, style: &egui::Style) -> egui::Frame {
        let frame = egui::Frame::new()
            .fill(style.visuals.panel_fill)
            .corner_radius(CornerRadius::same(CARD_RADIUS));
        if self.floating() {
            frame
        } else {
            frame.stroke(style.visuals.widgets.noninteractive.bg_stroke)
        }
    }

    /// The gap the Floating theme leaves between cards and around them.
    pub(crate) fn floating_gap() -> i8 {
        FLOATING_GAP
    }

    /// The viewport's background without an environment, as sRGB colors at
    /// its bottom and top: dark in every theme (splats are made to be seen
    /// on dark), tinted like the theme, a little lighter at the top. The
    /// dark themes' stay at most 40, which the app tests take as "nothing
    /// drawn here".
    pub(crate) fn viewport_background(self) -> ([u8; 3], [u8; 3]) {
        match self {
            Self::Graphite | Self::Dark => ([20, 20, 21], [35, 36, 39]),
            Self::Midnight => ([10, 12, 18], [22, 28, 40]),
            Self::Ember => ([19, 16, 14], [38, 31, 27]),
            Self::Floating => ([11, 12, 16], [28, 30, 38]),
            Self::Light => ([52, 52, 54], [86, 87, 90]),
        }
    }

    /// What's selected in the viewport is shown in this color: the theme's
    /// accent where that stands apart from the blue of locked splats and
    /// faces, which the other themes' accents are too close to once they're
    /// mixed with a splat's own color. Floating takes a pinker violet than
    /// its accent; Graphite, Dark and Light, blue themselves, a turquoise.
    pub(crate) fn selection_color(self) -> Color32 {
        match self {
            Self::Floating => Color32::from_rgb(205, 110, 255),
            Self::Graphite | Self::Dark | Self::Light => Color32::from_rgb(40, 215, 190),
            Self::Midnight => MIDNIGHT_ACCENT,
            Self::Ember => EMBER_ACCENT,
        }
    }

    fn visuals(self, card_opacity: f32) -> Visuals {
        // (window/panel, faint, extreme/input, widget fill, hover, accent)
        let (base, faint, extreme, widget, hover, accent) = match self {
            Self::Dark => return Visuals::dark(),
            Self::Floating => return floating_visuals(card_opacity),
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
                MIDNIGHT_ACCENT,
            ),
            Self::Ember => (
                Color32::from_rgb(38, 32, 29),
                Color32::from_rgb(45, 38, 34),
                Color32::from_rgb(24, 20, 18),
                Color32::from_rgb(58, 48, 42),
                Color32::from_rgb(72, 60, 52),
                EMBER_ACCENT,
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

/// The Floating theme's colors: panels `card_opacity` opaque, so the scene
/// shows through them; menus, popups and windows nearly opaque, as they're read
/// over whatever is behind. The text is a little brighter than egui's, to
/// read over splats.
fn floating_visuals(card_opacity: f32) -> Visuals {
    let alpha = (card_opacity * 255.0).round() as u8;
    let card = Color32::from_rgba_unmultiplied(24, 26, 33, alpha);
    let window = Color32::from_rgba_unmultiplied(24, 26, 33, 244);
    let faint = Color32::from_rgba_unmultiplied(44, 48, 62, 200);
    let input = Color32::from_rgba_unmultiplied(14, 15, 20, 220);
    let widget = Color32::from_rgba_unmultiplied(44, 48, 62, 235);
    let hover = Color32::from_rgba_unmultiplied(58, 63, 82, 245);
    let accent = Color32::from_rgb(154, 140, 255);
    let edge = Color32::from_white_alpha(18);
    let mut v = Visuals::dark();
    v.panel_fill = card;
    v.window_fill = window;
    v.faint_bg_color = faint;
    v.extreme_bg_color = input;
    v.code_bg_color = input;
    v.window_stroke = Stroke::new(1.0, edge);
    v.hyperlink_color = Color32::from_rgb(185, 175, 255);
    v.selection.bg_fill = accent.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(220, 214, 255));
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = card;
    w.noninteractive.weak_bg_fill = card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, edge);
    w.noninteractive.fg_stroke.color = Color32::from_rgb(196, 200, 212);
    w.inactive.bg_fill = widget;
    w.inactive.weak_bg_fill = widget;
    w.inactive.fg_stroke.color = Color32::from_rgb(214, 217, 228);
    w.hovered.bg_fill = hover;
    w.hovered.weak_bg_fill = hover;
    w.hovered.bg_stroke = Stroke::new(1.0, accent.gamma_multiply(0.7));
    w.active.bg_fill = accent.gamma_multiply(0.85);
    w.active.weak_bg_fill = accent.gamma_multiply(0.85);
    w.open.bg_fill = widget;
    w.open.weak_bg_fill = widget;
    v
}

#[cfg(test)]
mod tests {
    use glam::Vec3;
    use gw_core::attributes::{lab_distance, oklab};

    use super::Theme;

    /// On a mid-gray splat, every theme's selection looks unlike a locked
    /// splat (`splat.wgsl` mixes both as here).
    #[test]
    fn selection_colors_stand_apart_from_the_locked_tint() {
        let gray = Vec3::splat(0.5);
        let locked = oklab(gray.lerp(Vec3::new(0.3, 0.5, 0.9), 0.45));
        for theme in Theme::ALL {
            let c = theme.selection_color();
            let color = Vec3::new(c.r().into(), c.g().into(), c.b().into()) / 255.0;
            let apart = lab_distance(oklab(gray.lerp(color, 0.6)), locked, 1.0);
            assert!(apart > 0.1, "{}: {apart}", theme.label());
        }
    }

    /// The axis colors of number fields match the viewport's axes.
    #[test]
    fn axis_field_colors_match_the_viewport() {
        for (field, axis) in gw_plugin_kit::widgets::AXIS_COLORS
            .iter()
            .zip(gw_render::grid::AXIS_COLORS)
        {
            let expected = axis.map(|c| (c * 255.0).round() as u8);
            assert_eq!([field.r(), field.g(), field.b()], expected);
        }
    }
}
