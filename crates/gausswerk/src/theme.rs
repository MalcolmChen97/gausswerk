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
            // A little more room between rows and inside buttons than
            // denser editors have, so panels don't read as a wall of
            // widgets; as dense sideways, where the options bar needs room.
            style.spacing.item_spacing = egui::vec2(6.0, 5.0);
            style.spacing.button_padding = egui::vec2(6.0, 3.0);
            style.spacing.interact_size.y = 20.0;
            style.spacing.menu_margin = egui::Margin::same(6);
            style.spacing.window_margin = egui::Margin::same(10);
            // Softer corners than egui's 2 points; windows and menus rounder.
            let widgets = &mut style.visuals.widgets;
            for w in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                w.corner_radius = egui::CornerRadius::same(4);
            }
            style.visuals.window_corner_radius = egui::CornerRadius::same(8);
            style.visuals.menu_corner_radius = egui::CornerRadius::same(6);
        });
    }

    /// How the dock draws tab bars, tabs and the gaps between panels, from
    /// the egui `style` the theme set: tabs sit on a darker bar, the active
    /// one in the panel's color, joined to it.
    pub fn dock_style(style: &egui::Style) -> egui_dock::Style {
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
        dock.tab.tab_body.inner_margin = egui::Margin::same(8);
        dock.tab.tab_body.stroke = Stroke::NONE;
        let weak = v.weak_text_color();
        let radius = egui::CornerRadius {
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
            Self::Light => ([52, 52, 54], [86, 87, 90]),
        }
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
