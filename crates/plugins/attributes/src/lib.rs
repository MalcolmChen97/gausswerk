//! Select by Attributes: rules on splat attributes (color, opacity, size,
//! shape, position), each with a histogram of the active layer's splats
//! (where the selection lies) to pick a range on. Splats passing every rule are selected, live: each change
//! selects again, replacing the panel's last selection in the undo history
//! (see `SelectionStep::amend`), previewed while a range is dragged.
//!
//! The GPU does the work (`gw_core::attributes`, `attributes.wgsl`): the
//! filter is a selection "shape", and the histograms are counted on request
//! and arrive a few frames later in `EditorContext::histograms`.

use std::sync::Arc;

use glam::Vec3;
use gw_core::attributes::{
    Attribute, AttributeFilter, AttributeGroup, BINS, Histogram, MAX_RULES, OPEN, References, Rule,
    Scale, from_hsv,
};
use gw_core::{SelectionMode, SelectionShape};
use gw_plugin_api::egui::{self, Color32};
use gw_plugin_api::{
    EditorContext, Panel, PanelAbout, PanelKind, Role, SelectionKey, SelectionStep, glam, gw_core,
    icons,
};
use gw_plugin_kit::widgets;
use gw_plugin_kit::widgets::format_count;

mod histogram;
use self::histogram::{Grab, HistogramView, histogram_ui};

/// The Select by Attributes plugin.
pub struct AttributesPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    AttributesPlugin
}

impl gw_plugin_api::Plugin for AttributesPlugin {
    fn id(&self) -> &str {
        "gausswerk.attributes"
    }

    fn name(&self) -> &str {
        "Select by Attributes"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(AttributePanel::default());
    }
}

/// Height of a rule's histogram, in points.
const HISTOGRAM_HEIGHT: f32 = 56.0;
const SELECTION_COLOR: Color32 = Color32::from_rgb(255, 200, 30);

/// The panel's title.
pub(crate) const TITLE: &str = "Select by Attributes";

pub struct AttributePanel {
    rules: Vec<Rule>,
    references: References,
    mode: SelectionMode,
    /// The panel's selection operation: changes replace its last result.
    key: SelectionKey,
    /// The rules changed this frame (select again), or a range is being
    /// dragged (preview).
    changed: bool,
    dragging: bool,
    /// A preview stroke is open (begun but not finished).
    previewing: bool,
    /// A range being dragged on a rule's histogram.
    drag: Option<(usize, Grab)>,
    view: HistogramView,
}

impl Default for AttributePanel {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            references: References::default(),
            mode: SelectionMode::Set,
            key: SelectionKey::new(),
            changed: false,
            dragging: false,
            previewing: false,
            drag: None,
            view: HistogramView::default(),
        }
    }
}

impl AttributePanel {
    fn filter(&self) -> AttributeFilter {
        AttributeFilter {
            rules: self.rules.clone(),
            references: self.references,
        }
    }

    fn add_rule(&mut self, attribute: Attribute, ctx: &EditorContext<'_>) {
        if self.rules.len() >= MAX_RULES {
            return;
        }
        if attribute == Attribute::Distance && !self.rules.iter().any(|r| r.attribute == attribute)
        {
            self.references.center = ctx.camera().target;
        }
        self.rules.push(Rule::open(attribute));
    }

    /// A value at fraction `q` of an attribute's values, from the histograms
    /// (`fallback` until they're counted).
    fn quantile(&self, attribute: Attribute, q: f32, fallback: f32) -> f32 {
        self.view
            .get(attribute)
            .and_then(|h| h.quantile(q))
            .map_or(fallback, |axis| attribute.from_axis(axis))
    }

    fn presets_ui(&mut self, ui: &mut egui::Ui, ctx: &EditorContext<'_>) {
        ui.menu_button(format!("{} Presets", icons::FUNNEL), |ui| {
            let preset = |ui: &mut egui::Ui, label: &str, tip: &str| {
                let clicked = ui.button(label).on_hover_text(tip).clicked();
                if clicked {
                    ui.close();
                }
                clicked
            };
            let rules = if preset(
                ui,
                "Sky",
                "Large, bluish, bright splats: a start for selecting the sky. Narrow it \
                 with the histograms.",
            ) {
                vec![
                    Rule::new(Attribute::Hue, 180.0, 260.0),
                    Rule::new(Attribute::Saturation, 0.08, 1.0),
                    Rule::new(Attribute::Brightness, 0.35, 1.0),
                    Rule::new(
                        Attribute::Size,
                        self.quantile(Attribute::Size, 0.7, 0.0),
                        OPEN,
                    ),
                ]
            } else if preset(ui, "Large splats", "The largest 5 % of the splats.") {
                let size = self.quantile(Attribute::Size, 0.95, 0.0);
                vec![Rule::new(Attribute::Size, size, OPEN)]
            } else if preset(
                ui,
                "Faint splats",
                "Nearly transparent splats: they add little but haze and cost as much as \
                 any other.",
            ) {
                vec![Rule::new(Attribute::Opacity, 0.0, 0.1)]
            } else if preset(
                ui,
                "Needles",
                "Long thin splats (10 times longer than wide): often streaks and spikes.",
            ) {
                vec![Rule::new(Attribute::Elongation, 10.0, OPEN)]
            } else if preset(
                ui,
                "Far away",
                "The 5 % of splats farthest from the orbit point (middle-click in the view \
                 to set it): often floaters and distant background.",
            ) {
                // Measured from the orbit point now; the histogram is from the
                // old center until it's counted again.
                let same_center = self.references.center == ctx.camera().target;
                self.references.center = ctx.camera().target;
                let far = if same_center {
                    self.quantile(Attribute::Distance, 0.95, ctx.camera().distance * 4.0)
                } else {
                    ctx.camera().distance * 4.0
                };
                vec![Rule::new(Attribute::Distance, far, OPEN)]
            } else if preset(
                ui,
                "Shiny",
                "Splats whose color changes most with the viewing angle (top 5 %): \
                 reflections, and floaters that fake them.",
            ) {
                let v = self.quantile(Attribute::ViewDependence, 0.95, 0.1);
                vec![Rule::new(Attribute::ViewDependence, v, OPEN)]
            } else {
                return;
            };
            self.rules = rules;
            self.changed = true;
        });
    }

    fn add_rule_ui(&mut self, ui: &mut egui::Ui, ctx: &EditorContext<'_>) {
        // (Not disabled at the limit: `add_enabled_ui`'s child Ui would keep
        // the button from wrapping to the next row. `add_rule` ignores it.)
        ui.menu_button(format!("{} Add rule", icons::PLUS), |ui| {
            for group in AttributeGroup::ALL {
                ui.label(egui::RichText::new(group.label()).weak());
                for attribute in Attribute::ALL.into_iter().filter(|a| a.group() == group) {
                    if ui
                        .button(attribute.label())
                        .on_hover_text(attribute.description())
                        .clicked()
                    {
                        self.add_rule(attribute, ctx);
                        ui.close();
                    }
                }
            }
        });
    }

    /// One rule: its attribute, histogram and range. Returns `false` if it
    /// was removed.
    fn rule_ui(&mut self, ui: &mut egui::Ui, i: usize, ctx: &EditorContext<'_>) -> bool {
        let mut keep = true;
        let mut rule = self.rules[i];
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(("attribute rule", i))
                .selected_text(rule.attribute.label())
                .show_ui(ui, |ui| {
                    for group in AttributeGroup::ALL {
                        ui.label(egui::RichText::new(group.label()).weak());
                        for attribute in Attribute::ALL.into_iter().filter(|a| a.group() == group) {
                            let r = ui
                                .selectable_label(rule.attribute == attribute, attribute.label())
                                .on_hover_text(attribute.description());
                            if r.clicked() && rule.attribute != attribute {
                                rule = Rule::open(attribute);
                                if attribute == Attribute::Distance {
                                    self.references.center = ctx.camera().target;
                                }
                            }
                        }
                    }
                })
                .response
                .on_hover_text(rule.attribute.description());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(icons::X)
                    .on_hover_text("Remove this rule.")
                    .clicked()
                {
                    keep = false;
                }
                if ui
                    .selectable_label(rule.invert, "Invert")
                    .on_hover_text("Pass the splats outside the range instead.")
                    .clicked()
                {
                    rule.invert ^= true;
                }
            });
        });

        let histogram = self.view.get(rule.attribute).cloned();
        let histogram = histogram.as_ref();
        let grab = self.drag.filter(|(r, _)| *r == i).map(|(_, g)| g);
        let (grab, dragging) = histogram_ui(ui, &mut rule, histogram, grab);
        self.drag = match grab {
            Some(g) => Some((i, g)),
            None if self.drag.is_some_and(|(r, _)| r == i) => None,
            None => self.drag,
        };
        self.dragging |= dragging;

        ui.horizontal_wrapped(|ui| {
            let [lo, hi] = rule.attribute.limits();
            let data = histogram
                .and_then(|h| h.range)
                .map(|r| r.map(|a| rule.attribute.from_axis(a)));
            bound_field(
                ui,
                &mut rule.min,
                rule.attribute,
                lo,
                data.map(|d| d[0]),
                "No lower limit",
            );
            ui.label("to");
            bound_field(
                ui,
                &mut rule.max,
                rule.attribute,
                hi,
                data.map(|d| d[1]),
                "No upper limit",
            );
            if let Some(h) = histogram {
                let passing = passing_count(h, &rule);
                ui.label(egui::RichText::new(format!("{} pass", format_count(passing))).weak())
                    .on_hover_text("Splats passing this rule on its own (from the histogram).");
            }
        });
        self.references_ui(ui, rule.attribute, ctx);

        if rule != self.rules[i] {
            self.rules[i] = rule;
            self.changed = true;
        }
        if !keep {
            self.changed = true;
        }
        keep
    }

    /// What position- and color-relative rules measure against.
    fn references_ui(&mut self, ui: &mut egui::Ui, attribute: Attribute, ctx: &EditorContext<'_>) {
        let before = self.references;
        match attribute {
            Attribute::ColorDifference => {
                ui.horizontal_wrapped(|ui| {
                    ui.label("From");
                    let mut rgb = self.references.color.to_array();
                    ui.color_edit_button_rgb(&mut rgb);
                    self.references.color = Vec3::from(rgb);
                    if ui
                        .add_enabled(ctx.target().selected > 0, egui::Button::new("Selection's"))
                        .on_hover_text("The average color of the selected splats.")
                        .on_disabled_hover_text("Select some splats first.")
                        .clicked()
                    {
                        let indices = ctx.document().selected_indices();
                        let weights = vec![1.0; indices.len()];
                        if let Some(c) =
                            gw_core::paint::average_color(ctx.document(), &indices, &weights)
                        {
                            self.references.color = c;
                        }
                    }
                    let mut ignore = self.references.lightness == 0.0;
                    ui.checkbox(&mut ignore, "Ignore brightness").on_hover_text(
                        "Compare only hue and colorfulness, so shaded and lit parts match.",
                    );
                    self.references.lightness = if ignore { 0.0 } else { 1.0 };
                });
            }
            Attribute::Distance => {
                ui.horizontal_wrapped(|ui| {
                    let c = self.references.center;
                    ui.label(
                        egui::RichText::new(format!("From ({:.2}, {:.2}, {:.2})", c.x, c.y, c.z))
                            .weak(),
                    );
                    if ui
                        .button(format!("{} Orbit point", icons::CROSSHAIR))
                        .on_hover_text(
                            "Measure from the point the view orbits around (middle-click \
                             in the view to move it).",
                        )
                        .clicked()
                    {
                        self.references.center = ctx.camera().target;
                    }
                });
            }
            _ => {}
        }
        if self.references != before {
            self.changed = true;
        }
    }

    /// Selects (or previews) with the rules after a change.
    fn apply(&mut self, ctx: &mut EditorContext<'_>) {
        let can_select = ctx.can_edit();
        if !(self.changed || self.dragging || self.previewing) || !(self.previewing || can_select) {
            return;
        }
        let filter = self.filter();
        if filter.is_active() || self.previewing {
            let finish = !self.dragging;
            ctx.select(SelectionStep {
                mode: self.mode,
                finish,
                label: Some("Select by Attributes".into()),
                amend: Some(self.key),
                ..SelectionStep::new(SelectionShape::Attributes(Arc::new(filter)))
            });
            self.previewing = !finish;
        }
        self.changed = false;
    }
}

impl Panel for AttributePanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            // A live command, without a main action: the selection follows the
            // rules as they change. Its histograms are there to set it up with.
            kind: PanelKind::Command(Role::Select),
            icon: icons::SLIDERS_HORIZONTAL,
            description: "Selects splats by color, opacity, size, shape or position, with \
                          histograms.",
            help: "Selects the splats that pass every rule you add, on color, opacity, \
                  size, shape or position. Each rule's range is picked on a histogram, and \
                  the selection follows as you change it. Good for finding splats that are \
                  faint, huge or stretched.",
            keywords: &[
                "filter",
                "opacity",
                "size",
                "color",
                "histogram",
                "floaters",
                "transparent",
            ],
            order: 10,
            ..PanelAbout::new("attributes", TITLE)
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        let up = ctx.camera().up_frame * Vec3::Y;
        if !up.abs_diff_eq(self.references.up, 1e-4) {
            self.references.up = up;
        }
        self.view.update(ctx, self.references);
        self.dragging = false;

        // The histograms take the width they're given: keep it the panel's
        // (a vertical scroll area otherwise grows to its widest content).
        let width = ui.available_width();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.set_max_width(width);
            // Buttons wrap as a whole, never their text.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.horizontal_wrapped(|ui| {
                if widgets::selection_mode(ui, &mut self.mode, false) {
                    self.changed = true;
                }
                self.presets_ui(ui, ctx);
                self.add_rule_ui(ui, ctx);
            });
            ui.style_mut().wrap_mode = None;
            if self.rules.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "Add rules to select splats by color, opacity, size, shape or \
                         position, or start from a preset. Splats passing every rule are \
                         selected, and the selection follows as you change the rules.",
                    )
                    .weak(),
                );
            }
            let mut i = 0;
            while i < self.rules.len() {
                ui.separator();
                if self.rule_ui(ui, i, ctx) {
                    i += 1;
                } else {
                    self.rules.remove(i);
                    self.drag = None;
                }
            }
            if !self.rules.is_empty() {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button("Select again")
                        .on_hover_text(
                            "Select with these rules as a new step (e.g. to add the same \
                             again in Add mode after other edits), instead of replacing \
                             the last result.",
                        )
                        .clicked()
                    {
                        self.key = SelectionKey::new();
                        self.changed = true;
                    }
                    if ui.button("Clear rules").clicked() {
                        self.rules.clear();
                        self.drag = None;
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "{} selected",
                            format_count(ctx.target().selected)
                        ))
                        .weak(),
                    );
                });
            }
        });
        self.apply(ctx);
    }
}

/// A range end: a number field, or (when unlimited) a button that sets a
/// limit at the values' extreme.
fn bound_field(
    ui: &mut egui::Ui,
    value: &mut f32,
    attribute: Attribute,
    limit: f32,
    data: Option<f32>,
    open_tip: &str,
) {
    if limit.abs() >= OPEN && value.abs() >= OPEN {
        let text = if limit < 0.0 { "−∞" } else { "∞" };
        if ui
            .button(text)
            .on_hover_text(format!("{open_tip}. Click to set one."))
            .clicked()
        {
            *value = data.unwrap_or(0.0);
        }
        return;
    }
    let speed = match attribute.scale() {
        Scale::Log => (value.abs() * 0.01).max(1e-6) as f64,
        Scale::Linear => attribute
            .fixed_domain()
            .map_or((value.abs() * 0.005).max(1e-3), |[lo, hi]| {
                (hi - lo) / 300.0
            }) as f64,
    };
    let field = egui::DragValue::new(value).speed(speed);
    let field = match attribute {
        Attribute::Hue => field.range(0.0..=360.0).suffix("°").max_decimals(0),
        _ if attribute.fixed_domain().is_some() => field.range(0.0..=1.0).max_decimals(3),
        _ => field.custom_formatter(move |v, _| attribute.format(v as f32)),
    };
    ui.add(field);
    if limit.abs() >= OPEN && ui.small_button(icons::X).on_hover_text(open_tip).clicked() {
        *value = limit;
    }
}

/// How many splats in `h` pass `rule`, counting each bin by its center.
fn passing_count(h: &Histogram, rule: &Rule) -> usize {
    let [lo, hi] = h.domain;
    let mut count = 0u64;
    for (b, &c) in h.all.iter().enumerate() {
        let axis = lo + (b as f32 + 0.5) / BINS as f32 * (hi - lo);
        if rule.matches(rule.attribute.from_axis(axis)) {
            count += u64::from(c);
        }
    }
    // Outside the domain: below it is as the minimum, above as the maximum.
    let ends = [
        rule.attribute.limits()[0].max(-OPEN),
        rule.attribute.limits()[1],
    ];
    if let Some([min, max]) = h.range {
        for (side, axis) in [min, max].into_iter().enumerate() {
            let value = rule.attribute.from_axis(axis);
            let value = if value.is_finite() { value } else { ends[side] };
            if rule.matches(value) {
                count += u64::from(h.outside[side]);
            }
        }
    }
    count as usize
}

/// The display color at fraction `t` of a color attribute's axis, for the
/// strip under its histogram.
fn axis_color(attribute: Attribute, t: f32) -> Option<Color32> {
    let c = match attribute {
        Attribute::Hue => from_hsv([t * 360.0, 0.85, 0.9]),
        Attribute::Saturation => from_hsv([0.0, t, 0.85]),
        Attribute::Brightness => Vec3::splat(t),
        Attribute::Red => Vec3::new(t, 0.0, 0.0),
        Attribute::Green => Vec3::new(0.0, t, 0.0),
        Attribute::Blue => Vec3::new(0.0, 0.0, t),
        _ => return None,
    };
    let [r, g, b] = c.to_array().map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8);
    Some(Color32::from_rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passing_counts_bins_and_outliers() {
        let mut h = Histogram {
            domain: [0.0, 1.0],
            range: Some([-2.0, 5.0]),
            all: vec![0; BINS],
            selected: vec![0; BINS],
            outside: [3, 4],
            outside_selected: [0, 0],
        };
        h.all[0] = 10;
        h.all[BINS - 1] = 20;
        let height = |min, max| passing_count(&h, &Rule::new(Attribute::Height, min, max));
        assert_eq!(height(-OPEN, OPEN), 37);
        assert_eq!(height(0.5, OPEN), 24);
        assert_eq!(height(-OPEN, 0.5), 13);
        assert_eq!(height(0.0, 0.5), 10);
    }
}
