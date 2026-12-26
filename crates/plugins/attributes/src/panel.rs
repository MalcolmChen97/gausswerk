//! The Select by Attributes panel: rules on splat attributes (color, opacity, size,
//! shape, position), each with a histogram of the active layer's splats
//! (where the selection lies) to pick a range on. Splats passing every rule are selected, live: each change
//! selects again, replacing the panel's last selection in the undo history
//! (see `SelectionStep::amend`), previewed while a range is dragged.
//!
//! The GPU does the work (`gw_core::attributes`, `attributes.wgsl`): the
//! filter is a selection "shape", and the histograms are counted on request
//! and arrive a few frames later in `EditorContext::histograms`.

use std::sync::Arc;

use gw_core::SelectionShape;
use gw_core::attributes::{
    Attribute, AttributeGroup, BINS, Histogram, MAX_RULES, OPEN, Rule, Scale,
};
use gw_plugin_api::{
    EditorContext, Panel, PanelAbout, PanelKind, Role, SelectionStep, StepKey, egui, glam, gw_core,
    icons,
};
use gw_plugin_kit::form::{self, CheckboxLook, Decimals, Form};
use gw_plugin_kit::widgets::format_count;

mod histogram;
use self::histogram::{Axis, HistogramView, histogram};
use crate::command::{Settings, TITLE};

/// The presets, with what each is for ([`AttributePanel::preset`] has their
/// rules).
const PRESETS: [(&str, &str); 6] = [
    (
        "Sky",
        "Large, bluish, bright splats: a start for selecting the sky. Narrow it with the \
         histograms.",
    ),
    ("Large splats", "The largest 5 % of the splats."),
    (
        "Faint splats",
        "Nearly transparent splats: they add little but haze and cost as much as any other.",
    ),
    (
        "Needles",
        "Long thin splats (10 times longer than wide): often streaks and spikes.",
    ),
    (
        "Far away",
        "The 5 % of splats farthest from the orbit point (middle-click in the view to set it): \
         often floaters and distant background.",
    ),
    (
        "Shiny",
        "Splats whose color changes most with the viewing angle (top 5 %): reflections, and \
         floaters that fake them.",
    ),
];

pub(crate) struct AttributePanel {
    /// The command's settings, which this selects by, on the GPU.
    settings: Settings,
    /// The panel's selection operation: changes replace its last result.
    key: StepKey,
    /// The rules changed this frame (select again), or a range is being
    /// dragged (preview).
    changed: bool,
    dragging: bool,
    /// A preview stroke is open (begun but not finished).
    previewing: bool,
    view: HistogramView,
}

impl Default for AttributePanel {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            key: StepKey::new(),
            changed: false,
            dragging: false,
            previewing: false,
            view: HistogramView::default(),
        }
    }
}

impl AttributePanel {
    /// A value at fraction `q` of an attribute's values, from the histograms
    /// (`fallback` until they're counted).
    fn quantile(&self, attribute: Attribute, q: f32, fallback: f32) -> f32 {
        self.view
            .get(attribute)
            .and_then(|h| h.quantile(q))
            .map_or(fallback, |axis| attribute.from_axis(axis))
    }

    /// The rules of the preset `name`, from [`PRESETS`].
    fn preset(&mut self, name: &str, ctx: &EditorContext<'_>) -> Vec<Rule> {
        let above = |attribute, min| vec![Rule::new(attribute, min, OPEN)];
        let quantile = |attribute, q, fallback| self.quantile(attribute, q, fallback);
        match name {
            "Sky" => vec![
                Rule::new(Attribute::Hue, 180.0, 260.0),
                Rule::new(Attribute::Saturation, 0.08, 1.0),
                Rule::new(Attribute::Brightness, 0.35, 1.0),
                Rule::new(Attribute::Size, quantile(Attribute::Size, 0.7, 0.0), OPEN),
            ],
            "Large splats" => above(Attribute::Size, quantile(Attribute::Size, 0.95, 0.0)),
            "Faint splats" => vec![Rule::new(Attribute::Opacity, 0.0, 0.1)],
            "Needles" => above(Attribute::Elongation, 10.0),
            "Far away" => {
                let (center, far) = (ctx.camera().target, ctx.camera().distance * 4.0);
                // Measured from the orbit point now; the histogram is from the
                // old center until it's counted again.
                let far = match self.settings.references.center == center {
                    true => quantile(Attribute::Distance, 0.95, far),
                    false => far,
                };
                self.settings.references.center = center;
                above(Attribute::Distance, far)
            }
            _ => {
                let most = quantile(Attribute::ViewDependence, 0.95, 0.1);
                above(Attribute::ViewDependence, most)
            }
        }
    }

    fn write(&mut self, form: &mut Form, ctx: &EditorContext<'_>) {
        form.wrapped_row(|form| {
            self.changed |= form.selection_mode(&mut self.settings.mode).changed();
            form.menu_button(format!("{} Presets", icons::FUNNEL), |form| {
                for (name, hint) in PRESETS {
                    if form.button(name).hint(hint).clicked() {
                        self.settings.rules = self.preset(name, ctx);
                        self.changed = true;
                    }
                }
            });
            form.menu_button(format!("{} Add rule", icons::PLUS), |form| {
                self.add_rule(form, ctx);
            });
        });
        if self.settings.rules.is_empty() {
            form.dim(
                "Add rules to select splats by color, opacity, size, shape or position, or start \
                 from a preset. Splats passing every rule are selected, and the selection follows \
                 as you change the rules.",
            );
            return;
        }
        let mut removed = None;
        for i in 0..self.settings.rules.len() {
            form.separator();
            form.scope(i, |form| {
                if self.rule(form, i, ctx) {
                    removed = Some(i);
                }
            });
        }
        if let Some(i) = removed {
            self.settings.rules.remove(i);
            self.changed = true;
        }
        form.separator();
        form.wrapped_row(|form| {
            let again = form.button("Select again").hint(
                "Select with these rules as a new step (e.g. to add the same again in Add mode \
                 after other edits), instead of replacing the last result.",
            );
            if again.clicked() {
                self.key = StepKey::new();
                self.changed = true;
            }
            if form.button("Clear rules").clicked() {
                self.settings.rules.clear();
            }
            form.dim(format!("{} selected", format_count(ctx.target().selected)));
        });
    }

    fn add_rule(&mut self, form: &mut Form, ctx: &EditorContext<'_>) {
        for group in AttributeGroup::ALL {
            form.dim(group.label());
            for attribute in in_group(group) {
                let button = form.button(attribute.label()).hint(attribute.description());
                let Settings {
                    rules, references, ..
                } = &mut self.settings;
                if !button.clicked() || rules.len() >= MAX_RULES {
                    continue;
                }
                if attribute == Attribute::Distance
                    && !rules.iter().any(|r| r.attribute == attribute)
                {
                    references.center = ctx.camera().target;
                }
                rules.push(Rule::open(attribute));
            }
        }
    }

    /// One rule: its attribute, histogram and range. Returns whether it's to be
    /// removed.
    fn rule(&mut self, form: &mut Form, i: usize, ctx: &EditorContext<'_>) -> bool {
        let before = self.settings.rules[i];
        let mut rule = before;
        let mut remove = false;
        form.row(|form| {
            let mut attribute = rule.attribute;
            let hint = attribute.description();
            let grouped = AttributeGroup::ALL.into_iter().flat_map(in_group);
            let options = grouped.map(|a| (a, a.label(), a.description()));
            let mut at = 0;
            let headings = AttributeGroup::ALL.map(|group| {
                at += in_group(group).count();
                (at - in_group(group).count(), group.label())
            });
            let choice = form.choice("", &mut attribute, options).hint(hint);
            if choice.headings(headings).changed() {
                rule = Rule::open(attribute);
                if attribute == Attribute::Distance {
                    self.settings.references.center = ctx.camera().target;
                }
            }
            form.at_end(|form| {
                remove = form.icon_button(icons::X, "Remove this rule.").clicked();
                form.checkbox("Invert", &mut rule.invert)
                    .look(CheckboxLook::Pressed)
                    .hint("Pass the splats outside the range instead.");
            });
        });

        let counted = self.view.get(rule.attribute);
        let axis = Axis::new(rule.attribute, counted);
        let shown = axis.range(&rule);
        let mut range = shown;
        let label = format!("{} histogram", rule.attribute.label());
        let bars = histogram(&rule, counted, ctx.selection_color());
        self.dragging |= form.histogram(&label, &mut range, bars).dragging();
        // An end that wasn't moved keeps its value: its place is rounded, and
        // cut off at the edge.
        for (end, value) in [&mut rule.min, &mut rule.max].into_iter().enumerate() {
            if range[end] != shown[end] {
                *value = axis.value(range[end]);
            }
        }

        form.wrapped_row(|form| {
            let [lo, hi] = rule.attribute.limits();
            let data = counted
                .and_then(|h| h.range)
                .map(|r| r.map(|a| rule.attribute.from_axis(a)));
            let ends = [
                (&mut rule.min, lo, "No lower limit"),
                (&mut rule.max, hi, "No upper limit"),
            ];
            for (end, (value, limit, open_tip)) in ends.into_iter().enumerate() {
                if end == 1 {
                    form.text("to");
                }
                let extreme = data.map_or(0.0, |d| d[end]);
                form.scope(end, |form| {
                    bound(form, value, (rule.attribute, limit), extreme, open_tip);
                });
            }
            if let Some(h) = counted {
                form.dim(format!("{} pass", format_count(passing_count(h, &rule))))
                    .hint("Splats passing this rule on its own (from the histogram).");
            }
        });
        self.references(form, rule.attribute, ctx);
        self.settings.rules[i] = rule;
        self.changed |= rule != before;
        remove
    }

    /// What position- and color-relative rules measure against.
    fn references(&mut self, form: &mut Form, attribute: Attribute, ctx: &EditorContext<'_>) {
        let references = &mut self.settings.references;
        let before = *references;
        match attribute {
            Attribute::ColorDifference => form.wrapped_row(|form| {
                form.text("From");
                let mut rgb = references.color.to_array();
                form.color("", &mut rgb);
                references.color = rgb.into();
                let any = ctx.target().selected > 0;
                let hint = match any {
                    true => "The average color of the selected splats.",
                    false => "Select some splats first.",
                };
                if (form.button("Selection's").enabled(any).hint(hint)).clicked() {
                    let indices = ctx.document().selected_indices();
                    let weights = vec![1.0; indices.len()];
                    let average = gw_core::paint::average_color(ctx.document(), &indices, &weights);
                    references.color = average.unwrap_or(references.color);
                }
                let mut ignore = references.lightness == 0.0;
                form.checkbox("Ignore brightness", &mut ignore)
                    .hint("Compare only hue and colorfulness, so shaded and lit parts match.");
                references.lightness = if ignore { 0.0 } else { 1.0 };
            }),
            Attribute::Distance => form.wrapped_row(|form| {
                let c = references.center;
                form.dim(format!("From ({:.2}, {:.2}, {:.2})", c.x, c.y, c.z));
                let here = form.button(format!("{} Orbit point", icons::CROSSHAIR)).hint(
                    "Measure from the point the view orbits around (middle-click in the view to \
                     move it).",
                );
                if here.clicked() {
                    references.center = ctx.camera().target;
                }
            }),
            _ => {}
        }
        self.changed |= *references != before;
    }

    /// Selects (or previews) with the rules after a change.
    fn apply(&mut self, ctx: &mut EditorContext<'_>) {
        let can_select = ctx.can_edit();
        if !(self.changed || self.dragging || self.previewing) || !(self.previewing || can_select) {
            return;
        }
        let filter = self.settings.filter();
        if filter.is_active() || self.previewing {
            let finish = !self.dragging;
            ctx.select(SelectionStep {
                mode: self.settings.mode,
                finish,
                label: Some(TITLE.into()),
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
        let up = ctx.camera().up_frame * glam::Vec3::Y;
        if !up.abs_diff_eq(self.settings.references.up, 1e-4) {
            self.settings.references.up = up;
        }
        self.view.update(ctx, self.settings.references);
        self.dragging = false;
        form::show(ui, |form| self.write(form, ctx));
        self.apply(ctx);
    }
}

fn in_group(group: AttributeGroup) -> impl Iterator<Item = Attribute> {
    let all = Attribute::ALL.into_iter();
    all.filter(move |attribute| attribute.group() == group)
}

/// A range's end, whose limit is `limit`: a number, or (when unlimited) a
/// button that sets it to the values' `extreme`.
fn bound(
    form: &mut Form,
    value: &mut f32,
    (attribute, limit): (Attribute, f32),
    extreme: f32,
    open_tip: &str,
) {
    let unlimited = limit.abs() >= OPEN;
    if unlimited && value.abs() >= OPEN {
        let text = if limit < 0.0 { "−∞" } else { "∞" };
        let set = form
            .button(text)
            .hint(format!("{open_tip}. Click to set one."));
        if set.clicked() {
            *value = extreme;
        }
        return;
    }
    let speed = match (attribute.scale(), attribute.fixed_domain()) {
        (Scale::Log, _) => (value.abs() * 0.01).max(1e-6),
        (Scale::Linear, Some([lo, hi])) => (hi - lo) / 300.0,
        (Scale::Linear, None) => (value.abs() * 0.005).max(1e-3),
    };
    let field = form.number("", &mut *value).speed(speed.into());
    match attribute {
        Attribute::Hue => field
            .limits(0.0..=360.0)
            .unit("°")
            .decimals(Decimals::Fixed(0)),
        Attribute::Elongation => field.unit("×").decimals(Decimals::Fixed(1)),
        _ if attribute.fixed_domain().is_some() => {
            field.limits(0.0..=1.0).decimals(Decimals::AtMost(3))
        }
        _ => field.decimals(Decimals::Significant(3)),
    };
    if unlimited && form.icon_button(icons::X, open_tip).clicked() {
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
