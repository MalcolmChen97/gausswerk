//! Select by Attributes: rules on splat attributes (color, opacity, size,
//! shape, position), each with a histogram of the scene's splats to pick a
//! range on. Splats passing every rule are selected, live: each change
//! selects again, replacing the panel's last selection in the undo history
//! (see `SelectionStep::amend`), previewed while a range is dragged.
//!
//! The GPU does the work (`gw_core::attributes`, `attributes.wgsl`): the
//! filter is a selection "shape", and the histograms are counted on request
//! and arrive a few frames later in `EditorContext::histograms`.

use std::sync::Arc;

use glam::Vec3;
use gw_core::attributes::{
    Attribute, AttributeFilter, AttributeGroup, BINS, Histogram, HistogramRequest, Histograms,
    MAX_RULES, OPEN, References, Rule, Scale, from_hsv,
};
use gw_core::mesh::Id;
use gw_core::{SelectionMode, SelectionShape};
use gw_plugin_api::egui::{self, Color32, Pos2, Rect, Stroke};
use gw_plugin_api::{
    EditorContext, Panel, Role, SelectionKey, SelectionStep, glam, gw_core, icons,
};
use gw_plugin_kit::widgets;

use gw_plugin_kit::widgets::format_count;

/// The Select by Attributes plugin.
pub struct AttributesPlugin;

impl gw_plugin_api::Plugin for AttributesPlugin {
    fn name(&self) -> &str {
        "Select by Attributes"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(AttributePanel::default());
        registry.register_menu_item(ShowAttributes);
    }
}

/// Edit → Select by Attributes…: opens the panel. In the Edit menu plugin's
/// "select" group, after its Select All, None and Invert (it's registered
/// after them).
struct ShowAttributes;

impl gw_plugin_api::MenuItem for ShowAttributes {
    fn name(&self) -> &str {
        "Select by Attributes…"
    }

    fn menu(&self) -> gw_plugin_api::Menu {
        gw_plugin_api::Menu::Edit
    }

    fn group(&self) -> &str {
        "select"
    }

    fn hint(&self) -> Option<&str> {
        Some("Select splats by color, opacity, size, shape or position")
    }

    fn enabled(&self, _ctx: &EditorContext<'_>) -> bool {
        true
    }

    fn run(&mut self, ctx: &mut EditorContext<'_>) {
        ctx.show_panel(TITLE);
    }
}

/// Height of a rule's histogram, in points.
const HISTOGRAM_HEIGHT: f32 = 56.0;
/// How close (in points) a press must be to a range end to drag that end.
const GRAB_DISTANCE: f32 = 6.0;
const SELECTION_COLOR: Color32 = Color32::from_rgb(255, 200, 30);

/// The panel's title (Edit → Select by Attributes… opens it).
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

/// Which part of a range a drag on the histogram moves.
#[derive(Clone, Copy)]
enum Grab {
    Min,
    Max,
    /// A new range, from where the drag started (axis units).
    New(f32),
}

/// Keeps the histograms up to date: asks for them when what they show
/// changed, and narrows each domain to where its values are.
#[derive(Default)]
struct HistogramView {
    /// Per attribute: the domain shown (`None` = the values' range), and
    /// how often it was narrowed since it was last reset.
    domains: [Option<[f32; 2]>; Attribute::COUNT],
    narrowed: [u8; Attribute::COUNT],
    /// What the current tag asks for.
    asked: Option<Asked>,
    tag: u64,
    shown: Option<Histograms>,
}

#[derive(Clone, PartialEq)]
struct Asked {
    doc: Id,
    revision: u64,
    references: References,
    domains: [Option<[f32; 2]>; Attribute::COUNT],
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

impl HistogramView {
    fn get(&self, attribute: Attribute) -> Option<&Histogram> {
        self.shown.as_ref()?.get(attribute)
    }

    /// Asks for histograms if the shown ones are stale, and takes new ones.
    fn update(&mut self, ctx: &mut EditorContext<'_>, references: References) {
        let doc = ctx.document();
        if self.asked.as_ref().is_some_and(|a| a.doc != doc.id()) {
            // Another scene: start over.
            *self = Self::default();
        }
        let want = Asked {
            doc: doc.id(),
            revision: doc.revision(),
            references,
            domains: self.domains,
        };
        if self.asked.as_ref() != Some(&want) {
            self.tag += 1;
            self.asked = Some(want.clone());
        }
        if let Some(h) = ctx.histograms().filter(|h| h.tag == self.tag)
            && self.shown.as_ref().is_none_or(|s| s.tag != self.tag)
        {
            self.shown = Some(h.clone());
            self.adjust_domains();
        }
        if self.shown.as_ref().is_none_or(|s| s.tag != self.tag) {
            ctx.request_histograms(HistogramRequest {
                references,
                domains: want.domains,
                tag: self.tag,
            });
        }
    }

    /// Narrows domains to where the values are (outliers make the bulk of
    /// a plain min..max histogram a single bar), and widens them again when
    /// the values moved out (e.g. after deleting).
    fn adjust_domains(&mut self) {
        let Some(shown) = &self.shown else {
            return;
        };
        for attribute in Attribute::ALL {
            if attribute.fixed_domain().is_some() {
                continue;
            }
            let a = attribute.index();
            let Some(h) = shown.get(attribute) else {
                continue;
            };
            let total = h.total();
            let outside = u64::from(h.outside[0] + h.outside[1]);
            if self.domains[a].is_some() && outside * 20 > total {
                self.domains[a] = None;
                self.narrowed[a] = 0;
            } else if self.narrowed[a] < 3
                && let Some(bulk) = h.bulk_domain()
            {
                self.domains[a] = Some(bulk);
                self.narrowed[a] += 1;
            }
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
                    .on_hover_text("Remove this rule")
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
    fn title(&self) -> &str {
        TITLE
    }

    fn hint(&self) -> Option<&str> {
        Some("Select splats by opacity, size, color or position, with histograms")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "filter",
            "opacity",
            "size",
            "color",
            "histogram",
            "floaters",
            "transparent",
        ]
    }

    fn role(&self) -> Role {
        Role::Select
    }

    fn icon(&self) -> &str {
        icons::SLIDERS_HORIZONTAL
    }

    /// An operation: set up, run (live) and closed, as Decimate is. Its
    /// histograms are there to set it up with.
    fn is_dialog(&self) -> bool {
        true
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

/// Draws a rule's histogram with its range, and lets the range be dragged:
/// from empty space a new range, near an end that end. Dragging past an
/// edge leaves that end open. Double-click resets the range. Returns the
/// drag in progress and whether the range is being dragged.
/// Draws a rule's histogram with its range, and lets the range be dragged:
/// from empty space a new range, near an end that end. Dragging past an
/// edge leaves that end open. Double-click resets the range. Returns the
/// drag in progress and whether the range is being dragged.
fn histogram_ui(
    ui: &mut egui::Ui,
    rule: &mut Rule,
    histogram: Option<&Histogram>,
    grab: Option<Grab>,
) -> (Option<Grab>, bool) {
    let attribute = rule.attribute;
    let strip = if axis_color(attribute, 0.0).is_some() {
        6.0
    } else {
        0.0
    };
    let width = ui.available_width().max(60.0);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, HISTOGRAM_HEIGHT + strip),
        egui::Sense::click_and_drag(),
    );
    let label = format!("{} histogram", attribute.label());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &label));
    let bars = Rect::from_min_size(rect.min, egui::vec2(width, HISTOGRAM_HEIGHT));
    let domain = histogram
        .map(|h| h.domain)
        .or(attribute.fixed_domain())
        .unwrap_or([0.0, 1.0]);
    let axis = HistogramAxis {
        attribute,
        domain,
        bars,
    };

    // Interaction first, so this frame's drawing shows its result.
    let press = ui.input(|i| i.pointer.press_origin());
    let (grab, dragging) = drag_range(&response, press, rule, axis, grab);
    if response.double_clicked() {
        *rule = Rule {
            invert: rule.invert,
            ..Rule::open(attribute)
        };
    }

    let painter = ui.painter_at(rect);
    paint_histogram(&painter, ui.visuals(), rule, histogram, axis);
    if strip > 0.0 {
        let strip = Rect::from_x_y_ranges(bars.x_range(), bars.bottom()..=rect.bottom());
        paint_axis_colors(&painter, attribute, domain, strip);
    }
    let _ = response.on_hover_ui_at_pointer(|ui| hover_ui(ui, axis, histogram));
    (grab, dragging)
}

/// Where values lie across a histogram: its `domain` (in the attribute's
/// axis units) spread over `bars`.
#[derive(Clone, Copy)]
struct HistogramAxis {
    attribute: Attribute,
    domain: [f32; 2],
    bars: Rect,
}

impl HistogramAxis {
    /// Where `value` lies, from 0 at the left to 1 at the right (open ends
    /// at the edges).
    fn t_of(self, value: f32) -> f32 {
        let domain = self.domain;
        if value >= OPEN {
            return 1.0;
        }
        if value <= -OPEN {
            return 0.0;
        }
        ((self.attribute.to_axis(value) - domain[0]) / (domain[1] - domain[0])).clamp(0.0, 1.0)
    }

    fn x_of(self, t: f32) -> f32 {
        self.bars.left() + t * self.bars.width()
    }

    /// The value under `x`; past an edge, that end's limit.
    fn value_at(self, x: f32) -> f32 {
        let domain = self.domain;
        let t = (x - self.bars.left()) / self.bars.width();
        let [lo, hi] = self.attribute.limits();
        if t <= 0.0 {
            lo
        } else if t >= 1.0 {
            hi
        } else {
            self.attribute
                .from_axis(domain[0] + t * (domain[1] - domain[0]))
        }
    }
}

/// Moves `rule`'s range as `response` is dragged (`press` where the button
/// went down): from empty space a new range, near an end that end. Returns
/// the drag in progress and whether the range is being dragged.
fn drag_range(
    response: &egui::Response,
    press: Option<Pos2>,
    rule: &mut Rule,
    axis: HistogramAxis,
    mut grab: Option<Grab>,
) -> (Option<Grab>, bool) {
    let attribute = rule.attribute;
    let mut dragging = false;
    // From where the button went down: a drag only starts once the pointer
    // has moved a little.
    if response.drag_started()
        && let Some(pos) = press.or(response.interact_pointer_pos())
    {
        let (x_min, x_max) = (
            axis.x_of(axis.t_of(rule.min)),
            axis.x_of(axis.t_of(rule.max)),
        );
        let (d_min, d_max) = ((pos.x - x_min).abs(), (pos.x - x_max).abs());
        grab = Some(if !rule.passes_all() && d_min.min(d_max) <= GRAB_DISTANCE {
            if d_min <= d_max { Grab::Min } else { Grab::Max }
        } else {
            Grab::New(pos.x)
        });
    }
    if let Some(g) = grab
        && let Some(pos) = response.interact_pointer_pos()
        && (response.dragged() || response.drag_stopped())
    {
        let v = axis.value_at(pos.x);
        match g {
            Grab::New(anchor) => {
                let (a, b) = (anchor.min(pos.x), anchor.max(pos.x));
                rule.min = axis.value_at(a);
                rule.max = axis.value_at(b);
            }
            Grab::Min => {
                rule.min = v;
                // Only hue ranges may wrap around: elsewhere the ends swap.
                if !attribute.wraps() && rule.min > rule.max {
                    std::mem::swap(&mut rule.min, &mut rule.max);
                    grab = Some(Grab::Max);
                }
            }
            Grab::Max => {
                rule.max = v;
                if !attribute.wraps() && rule.min > rule.max {
                    std::mem::swap(&mut rule.min, &mut rule.max);
                    grab = Some(Grab::Min);
                }
            }
        }
        dragging = response.dragged() && !response.drag_stopped();
    }
    if !response.dragged() {
        grab = None;
    }
    (grab, dragging)
}

/// The histogram's bars under `rule`'s range, shaded where splats pass, and
/// the range's ends; "Counting…" until there is a `histogram`.
fn paint_histogram(
    painter: &egui::Painter,
    visuals: &egui::Visuals,
    rule: &Rule,
    histogram: Option<&Histogram>,
    axis: HistogramAxis,
) {
    let bars = axis.bars;
    painter.rect_filled(bars, 2.0, visuals.extreme_bg_color);

    // The range: shaded where splats pass.
    let (t0, t1) = (axis.t_of(rule.min), axis.t_of(rule.max));
    let mut spans = if rule.wrapped() {
        vec![(t0, 1.0), (0.0, t1)]
    } else {
        vec![(t0, t1)]
    };
    if rule.invert {
        spans = complement(&spans);
    }
    let shade = SELECTION_COLOR.gamma_multiply(0.12);
    for &(a, b) in &spans {
        let span = Rect::from_x_y_ranges(axis.x_of(a)..=axis.x_of(b), bars.y_range());
        painter.rect_filled(span, 0.0, shade);
    }

    match histogram {
        Some(h) => paint_bars(painter, visuals, rule, h, bars),
        None => {
            painter.text(
                bars.center(),
                egui::Align2::CENTER_CENTER,
                "Counting…",
                egui::FontId::proportional(11.0),
                visuals.weak_text_color(),
            );
        }
    }

    // The range's ends.
    if !rule.passes_all() {
        let stroke = Stroke::new(1.5, SELECTION_COLOR);
        for (value, t) in [(rule.min, t0), (rule.max, t1)] {
            if value.abs() < OPEN {
                let x = axis.x_of(t);
                painter.line_segment(
                    [Pos2::new(x, bars.top()), Pos2::new(x, bars.bottom())],
                    stroke,
                );
            }
        }
    }
}

/// `h`'s bins as bars over `bars`, dimmed where `rule` fails, the selected
/// splats' share of each on its bottom, and the counts beyond the domain.
fn paint_bars(
    painter: &egui::Painter,
    visuals: &egui::Visuals,
    rule: &Rule,
    h: &Histogram,
    bars: Rect,
) {
    let attribute = rule.attribute;
    let peak = h.all.iter().copied().max().unwrap_or(0).max(1) as f32;
    // Log heights: one tall bin would flatten the rest.
    let height = |c: u32| (1.0 + c as f32).ln() / (1.0 + peak).ln() * (bars.height() - 2.0);
    let bin_width = bars.width() / BINS as f32;
    let passing = visuals.text_color().gamma_multiply(0.75);
    let failing = visuals.weak_text_color().gamma_multiply(0.5);
    for (b, (&all, &selected)) in h.all.iter().zip(&h.selected).enumerate() {
        if all == 0 {
            continue;
        }
        let x0 = bars.left() + b as f32 * bin_width;
        let center = attribute
            .from_axis(h.domain[0] + (b as f32 + 0.5) / BINS as f32 * (h.domain[1] - h.domain[0]));
        let color = if rule.matches(center) {
            passing
        } else {
            failing
        };
        let bar = Rect::from_min_max(
            Pos2::new(x0, bars.bottom() - height(all)),
            Pos2::new(x0 + bin_width.max(1.0), bars.bottom()),
        );
        painter.rect_filled(bar, 0.0, color);
        if selected > 0 {
            // The selected splats' share of the bar, on its bottom.
            let share = height(all) * selected as f32 / all as f32;
            let part = Rect::from_min_max(
                Pos2::new(x0, bars.bottom() - share),
                Pos2::new(x0 + bin_width.max(1.0), bars.bottom()),
            );
            painter.rect_filled(part, 0.0, SELECTION_COLOR.gamma_multiply(0.8));
        }
    }
    // Splats beyond the domain, at its ends.
    let font = egui::FontId::proportional(10.0);
    let weak = visuals.weak_text_color();
    if h.outside[0] > 0 {
        painter.text(
            bars.left_top() + egui::vec2(2.0, 1.0),
            egui::Align2::LEFT_TOP,
            format!("‹ {}", format_count(h.outside[0] as usize)),
            font.clone(),
            weak,
        );
    }
    if h.outside[1] > 0 {
        painter.text(
            bars.right_top() + egui::vec2(-2.0, 1.0),
            egui::Align2::RIGHT_TOP,
            format!("{} ›", format_count(h.outside[1] as usize)),
            font,
            weak,
        );
    }
}

/// The colors along a color attribute's axis, in `strip`.
fn paint_axis_colors(
    painter: &egui::Painter,
    attribute: Attribute,
    domain: [f32; 2],
    strip_rect: Rect,
) {
    let steps = 48;
    for k in 0..steps {
        let (a, b) = (k as f32 / steps as f32, (k + 1) as f32 / steps as f32);
        // The axis is linear for color attributes, so t is the value.
        let value = domain[0] + (a + b) * 0.5 * (domain[1] - domain[0]);
        let full = attribute.fixed_domain().map_or(1.0, |[_, hi]| hi);
        if let Some(color) = axis_color(attribute, value / full) {
            let cell = Rect::from_x_y_ranges(
                strip_rect.left() + a * strip_rect.width()
                    ..=strip_rect.left() + b * strip_rect.width(),
                strip_rect.y_range(),
            );
            painter.rect_filled(cell, 0.0, color);
        }
    }
}

/// The value under the pointer, and how many splats its bin holds.
fn hover_ui(ui: &mut egui::Ui, axis: HistogramAxis, histogram: Option<&Histogram>) {
    let HistogramAxis {
        attribute,
        domain,
        bars,
    } = axis;
    if let Some(pos) = ui.ctx().pointer_latest_pos() {
        let t = ((pos.x - bars.left()) / bars.width()).clamp(0.0, 1.0);
        let at = domain[0] + t * (domain[1] - domain[0]);
        let mut text = attribute.format(attribute.from_axis(at));
        if let Some(h) = histogram
            && let Some(b) = h.bin_of(at)
        {
            text += &format!(
                "\n{} splats ({} selected)",
                format_count(h.all[b] as usize),
                format_count(h.selected[b] as usize)
            );
        }
        ui.label(text);
        ui.label(
            egui::RichText::new(
                "Drag to pick a range · past an edge: no limit · double-click: reset",
            )
            .weak(),
        );
    }
}

/// The parts of 0..1 not covered by `spans` (which don't overlap).
fn complement(spans: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut sorted = spans.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut at = 0.0;
    for (a, b) in sorted {
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
    }
    if at < 1.0 {
        out.push((at, 1.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complement_of_spans() {
        assert_eq!(complement(&[(0.2, 0.5)]), [(0.0, 0.2), (0.5, 1.0)]);
        assert_eq!(complement(&[(0.8, 1.0), (0.0, 0.1)]), [(0.1, 0.8)]);
        assert!(complement(&[(0.0, 1.0)]).is_empty());
    }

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
