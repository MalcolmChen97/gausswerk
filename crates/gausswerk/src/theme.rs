//! UI theme presets.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontFamily, Margin, Stroke, Visuals};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Theme {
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

impl Theme {
    /// In menu order, the default first.
    pub const ALL: [Theme; 6] = [
        Self::Floating,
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
            Self::Floating => "Floating",
            Self::Light => "Light",
        }
    }

    /// Whether the viewport is drawn under the whole window, the menu bar,
    /// the dock's panels and the status bar being see-through cards over
    /// it. The part of the viewport no panel covers stays the viewport for
    /// the camera, tools and picking.
    pub fn floating(self) -> bool {
        self == Self::Floating
    }

    pub fn apply(self, ctx: &egui::Context) {
        let theme = if self == Self::Light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        };
        ctx.set_theme(theme);
        ctx.set_visuals(self.visuals());
        ctx.set_fonts(self.fonts());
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

    /// How the dock draws tab bars, tabs and the gaps between panels, from
    /// the egui `style` the theme set: tabs sit on a darker bar, the active
    /// one in the panel's color, joined to it. In the Floating theme each
    /// panel is a card with see-through gaps around it.
    pub fn dock_style(self, style: &egui::Style) -> egui_dock::Style {
        if self.floating() {
            return floating_dock_style(style);
        }
        let v = &style.visuals;
        let mut dock = egui_dock::Style::from_egui(style);
        let gap = v.extreme_bg_color;
        dock.separator.width = 2.0;
        dock.separator.color_idle = gap;
        dock.separator.color_hovered = v.selection.stroke.color.gamma_multiply(0.6);
        dock.separator.color_dragged = v.selection.stroke.color;
        dock.tab_bar.bg_fill = gap;
        dock.tab_bar.height = 26.0;
        dock.tab_bar.hline_color = gap;
        dock.tab.spacing = 2.0;
        dock.tab.hline_below_active_tab_name = false;
        dock.tab.tab_body.inner_margin = Margin::same(8);
        dock.tab.tab_body.stroke = Stroke::NONE;
        let weak = v.weak_text_color();
        let radius = CornerRadius {
            nw: 4,
            ne: 4,
            sw: 0,
            se: 0,
        };
        for tab in [
            &mut dock.tab.active,
            &mut dock.tab.focused,
            &mut dock.tab.active_with_kb_focus,
            &mut dock.tab.focused_with_kb_focus,
        ] {
            tab.bg_fill = v.panel_fill;
            tab.outline_color = v.panel_fill;
            tab.text_color = v.strong_text_color();
            tab.corner_radius = radius;
        }
        for tab in [&mut dock.tab.inactive, &mut dock.tab.inactive_with_kb_focus] {
            tab.bg_fill = gap;
            tab.outline_color = gap;
            tab.text_color = weak;
            tab.corner_radius = radius;
        }
        dock.tab.hovered.bg_fill = v.faint_bg_color;
        dock.tab.hovered.outline_color = v.faint_bg_color;
        dock.tab.hovered.text_color = v.text_color();
        dock.tab.hovered.corner_radius = radius;
        dock.buttons.close_tab_color = weak;
        dock.buttons.collapse_tabs_color = weak;
        dock.buttons.close_all_tabs_color = weak;
        dock.overlay.selection_color = v.selection.bg_fill.gamma_multiply(0.5);
        dock
    }

    /// The frame of a bar over the viewport (the menu bar, the status bar,
    /// the tool options): in the Floating theme a card `outer` away from
    /// what's around it, else `None` (the panel's own frame).
    pub fn bar_frame(self, style: &egui::Style, outer: Margin) -> Option<egui::Frame> {
        self.floating().then(|| {
            egui::Frame::new()
                .fill(style.visuals.panel_fill)
                .corner_radius(CornerRadius::same(CARD_RADIUS))
                .inner_margin(Margin::symmetric(8, 3))
                .outer_margin(outer)
        })
    }

    /// The gap the Floating theme leaves between cards, for bars laid out
    /// outside the dock.
    pub fn floating_gap() -> i8 {
        FLOATING_GAP
    }

    /// The viewport's background without an environment, as sRGB colors at
    /// its bottom and top: dark in every theme (splats are made to be seen
    /// on dark), tinted like the theme, a little lighter at the top. The
    /// dark themes' stay at most 40, which the app tests take as "nothing
    /// drawn here".
    pub fn viewport_background(self) -> ([u8; 3], [u8; 3]) {
        match self {
            Self::Graphite | Self::Dark => ([20, 20, 21], [35, 36, 39]),
            Self::Midnight => ([10, 12, 18], [22, 28, 40]),
            Self::Ember => ([19, 16, 14], [38, 31, 27]),
            Self::Floating => ([11, 12, 16], [28, 30, 38]),
            Self::Light => ([52, 52, 54], [86, 87, 90]),
        }
    }

    fn visuals(self) -> Visuals {
        // (window/panel, faint, extreme/input, widget fill, hover, accent)
        let (base, faint, extreme, widget, hover, accent) = match self {
            Self::Dark => return Visuals::dark(),
            Self::Floating => return floating_visuals(),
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

/// The Floating theme's colors: panels 80% opaque, so the scene shows
/// through them; menus, popups and windows nearly opaque, as they're read
/// over whatever is behind. The text is a little brighter than egui's, to
/// read over splats.
fn floating_visuals() -> Visuals {
    let card = Color32::from_rgba_unmultiplied(24, 26, 33, 204);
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

/// The Floating theme's dock: every panel a card (its tab bar the card's
/// top, the active tab a pill in it), see-through gaps between them and at
/// the window's edges, and no tab bar over the viewport.
fn floating_dock_style(style: &egui::Style) -> egui_dock::Style {
    let v = &style.visuals;
    let mut dock = egui_dock::Style::from_egui(style);
    let card = v.panel_fill;
    let accent = v.selection.stroke.color;
    dock.dock_area_padding = Some(Margin::same(FLOATING_GAP));
    dock.main_surface_border_stroke = Stroke::NONE;
    dock.separator.width = f32::from(FLOATING_GAP);
    dock.separator.color_idle = Color32::TRANSPARENT;
    dock.separator.color_hovered = accent.gamma_multiply(0.35);
    dock.separator.color_dragged = accent.gamma_multiply(0.7);
    dock.tab_bar.bg_fill = card;
    dock.tab_bar.height = 30.0;
    dock.tab_bar.hline_color = Color32::TRANSPARENT;
    dock.tab_bar.corner_radius = CornerRadius {
        nw: CARD_RADIUS,
        ne: CARD_RADIUS,
        sw: 0,
        se: 0,
    };
    dock.tab_bar.inner_margin = Margin::symmetric(6, 3);
    dock.tab.spacing = 4.0;
    dock.tab.hline_below_active_tab_name = false;
    dock.tab.tab_body.inner_margin = Margin::same(10);
    dock.tab.tab_body.stroke = Stroke::NONE;
    dock.tab.tab_body.bg_fill = card;
    dock.tab.tab_body.corner_radius = CornerRadius {
        nw: 0,
        ne: 0,
        sw: CARD_RADIUS,
        se: CARD_RADIUS,
    };
    let weak = v.weak_text_color();
    let pill = CornerRadius::same(8);
    for tab in [
        &mut dock.tab.active,
        &mut dock.tab.focused,
        &mut dock.tab.active_with_kb_focus,
        &mut dock.tab.focused_with_kb_focus,
    ] {
        tab.bg_fill = v.widgets.inactive.bg_fill;
        tab.outline_color = Color32::TRANSPARENT;
        tab.text_color = v.strong_text_color();
        tab.corner_radius = pill;
    }
    for tab in [&mut dock.tab.inactive, &mut dock.tab.inactive_with_kb_focus] {
        tab.bg_fill = Color32::TRANSPARENT;
        tab.outline_color = Color32::TRANSPARENT;
        tab.text_color = weak;
        tab.corner_radius = pill;
    }
    dock.tab.hovered.bg_fill = v.faint_bg_color;
    dock.tab.hovered.outline_color = Color32::TRANSPARENT;
    dock.tab.hovered.text_color = v.text_color();
    dock.tab.hovered.corner_radius = pill;
    dock.buttons.close_tab_color = weak;
    dock.buttons.collapse_tabs_color = weak;
    dock.buttons.close_all_tabs_color = weak;
    // The viewport's tab bar is hidden; egui_dock would put a button to
    // show it again in the viewport's corner.
    dock.buttons.show_tab_bar_size = 0.0;
    dock.buttons.show_tab_bar_color = Color32::TRANSPARENT;
    dock.buttons.show_tab_bar_active_color = Color32::TRANSPARENT;
    dock.overlay.selection_color = accent.gamma_multiply(0.3);
    dock
}

#[cfg(test)]
mod tests {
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
