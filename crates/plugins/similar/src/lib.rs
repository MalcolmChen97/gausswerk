//! Select Similar: click a splat to select every splat like it (by color,
//! and optionally size, opacity and distance), e.g. all the sky's splats.
//!
//! A click samples the splats under the cursor (a small GPU brush stroke
//! whose hits come back to [`Tool::receive`]), averages them by how
//! much of each is seen ([`Sample::seen`]), then selects with an attribute
//! filter built around that ([`Similarity::filter`]).
//! Changing the tolerances afterwards selects again around the same sample,
//! replacing the last result rather than adding undo steps
//! ([`SelectionStep::amend`]); while a value is dragged, the result is
//! previewed.

use std::sync::Arc;

use glam::{Mat4, Vec3};
use gw_core::attributes::{Sample, Similarity};
use gw_core::{Document, Named, SelectionMode, SelectionShape};
use gw_plugin_api::egui::{self, Stroke};
use gw_plugin_api::{
    EditorContext, Role, SelectionStep, SharedOptions, StepKey, StrokeResult, StrokeUse, Tool,
    ToolAbout, ToolContext, glam, gw_core, icons,
};
use gw_plugin_kit::form::{self, CheckboxLook, Decimals, Entry, Form};
use gw_plugin_kit::widgets;

/// The Select Similar plugin.
pub struct SimilarPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    SimilarPlugin
}

impl gw_plugin_api::Plugin for SimilarPlugin {
    fn id(&self) -> &str {
        "gausswerk.similar"
    }

    fn name(&self) -> &str {
        "Select Similar"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(SimilarSelect::default());
    }
}

pub struct SimilarSelect {
    pub similarity: Similarity,
    /// Radius around the click that is sampled, in points.
    pub sample_radius: f32,
    /// A click's sample being read back.
    sampling: Option<Sampling>,
    /// A sample that arrived, to select with next frame.
    arrived: Option<(Sample, SelectionMode)>,
    /// What was selected last; changed settings select again with it.
    last: Option<LastPick>,
    /// The settings changed this frame, or one is being dragged.
    changed: bool,
    dragging: bool,
    /// A preview stroke is open (begun but not finished).
    previewing: bool,
    /// The click hit nothing to sample.
    missed: bool,
    /// The distance limit was just turned on: start it at a size that fits
    /// the view.
    fit_radius: bool,
}

/// A click being sampled: the mode to select in, and the camera (world to
/// view) it was seen from.
struct Sampling {
    mode: SelectionMode,
    view: Mat4,
}

struct LastPick {
    sample: Sample,
    mode: SelectionMode,
    key: StepKey,
    up: Vec3,
}

impl Default for SimilarSelect {
    fn default() -> Self {
        Self {
            similarity: Similarity::default(),
            sample_radius: 5.0,
            sampling: None,
            arrived: None,
            last: None,
            changed: false,
            dragging: false,
            previewing: false,
            missed: false,
            fit_radius: false,
        }
    }
}

impl SimilarSelect {
    fn select_step(&self, last: &LastPick, finish: bool) -> SelectionStep {
        let filter = self.similarity.filter(&last.sample, last.up);
        SelectionStep {
            mode: last.mode,
            finish,
            label: Some("Select Similar".into()),
            amend: Some(last.key),
            ..SelectionStep::new(SelectionShape::Attributes(Arc::new(filter)))
        }
    }

    /// Takes in what the user did to a setting's widget.
    fn heed(&mut self, entry: &Entry<'_>) {
        self.changed |= entry.changed();
        self.dragging |= entry.dragging();
    }

    /// An optional limit: a checkbox, then its value when on.
    fn optional(
        &mut self,
        form: &mut Form,
        (label, tip): (&str, &str),
        get: fn(&mut Similarity) -> &mut Option<f32>,
        default: f32,
        field: impl for<'f> FnOnce(&'f mut Form, &mut f32) -> Entry<'f>,
    ) {
        let mut on = get(&mut self.similarity).is_some();
        let checkbox = form.checkbox(label, &mut on).hint(tip);
        if checkbox.changed() {
            *get(&mut self.similarity) = on.then_some(default);
        }
        self.heed(&checkbox);
        if let Some(value) = get(&mut self.similarity) {
            let number = field(form, value);
            self.heed(&number);
        }
    }

    fn options(&mut self, form: &mut Form) {
        if let Some(last) = &self.last {
            let count = widgets::format_count(last.sample.count);
            form.swatch("", last.sample.color).hint(format!(
                "The sampled color ({count} splats under the click)"
            ));
        } else if self.missed {
            form.dim("Nothing there to sample");
        }
        let color = form
            .number_within("Color", &mut self.similarity.color, 0.0..=0.5)
            .hint(
                "How different a color may be (perceptually, Oklab): 0.02 is barely \
                 visible, 0.1 clearly different.",
            );
        self.heed(&color);
        let ignore = form
            .checkbox("Ignore brightness", &mut self.similarity.ignore_lightness)
            .look(CheckboxLook::Toggle(icons::SUN_DIM))
            .hint("Compare only hue and colorfulness, so shaded and lit parts match.");
        self.heed(&ignore);
        form.separator();
        self.optional(
            form,
            (
                "Size",
                "Only splats of about the sampled size: within this factor (2 = half to double).",
            ),
            |s| &mut s.size,
            2.0,
            |form, v| form.number_within("×", v, 1.0..=10.0),
        );
        self.optional(
            form,
            (
                "Opacity",
                "Only splats of about the sampled opacity: within this much.",
            ),
            |s| &mut s.opacity,
            0.2,
            |form, v| form.number_within("±", v, 0.0..=1.0),
        );
        self.optional(
            form,
            (
                "Within",
                "Only splats within this distance of the sampled point (scene units).",
            ),
            |s| &mut s.radius,
            1.0,
            |form, v| {
                let speed = (f64::from(*v) * 0.01).max(1e-4);
                form.number("", v)
                    .limits(0.0..=f32::MAX.into())
                    .speed(speed)
                    .decimals(Decimals::AtMost(3))
            },
        );
        form.more_options(|form| {
            form.slider("Sample radius", &mut self.sample_radius, 1.0..=30.0)
                .unit(" points")
                .hint(
                    "The splats this close to the click are averaged. The depth limit \
                     (Surface if it's off) keeps what's behind out.",
                );
        });
    }
}

impl Tool for SimilarSelect {
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            shortcut: Some(egui::Key::K),
            icon: icons::MAGIC_WAND,
            role: Role::Select,
            description: "Selects every splat like the one clicked: by color, and optionally size, opacity and distance.",
            help: "Click a splat to select every splat like it: one click on the sky takes \
                  all of it. It goes by color, and optionally by size, opacity and \
                  distance. Changing the tolerances afterwards selects again around the \
                  same spot.",
            keywords: &["color", "magic wand", "sky", "like this"],
            shared_options: SharedOptions {
                whole_gaussian: false,
                ..SharedOptions::SELECTION
            },
            order: 30,
            ..ToolAbout::new("select-similar", "Select Similar")
        }
    }

    fn instructions(&self) -> Option<String> {
        Some(
            "Click: select every splat like the one there · Shift: add · Ctrl: subtract · \
             Shift+Ctrl: intersect"
                .into(),
        )
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        let was_limited = self.similarity.radius.is_some();
        self.dragging = false;
        form::show(ui, |form| self.options(form));
        self.fit_radius |= !was_limited && self.similarity.radius.is_some();
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, pressed, modifiers) = ctx.ui().input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed(),
                i.modifiers,
            )
        });
        if std::mem::take(&mut self.fit_radius) {
            self.similarity.radius = Some(ctx.camera().distance * 0.25);
        }
        let can_select = ctx.can_edit();

        // The cursor: the sampled area, and the mode.
        if let Some(pos) = pointer.filter(|_| ctx.response().contains_pointer()) {
            ctx.painter().circle_stroke(
                pos,
                self.sample_radius.max(3.0),
                Stroke::new(1.5, ctx.selection_color()),
            );
            let badge = match ctx.selection().mode_with(modifiers) {
                SelectionMode::Set => "",
                SelectionMode::Add => "+",
                SelectionMode::Subtract => "−",
                SelectionMode::Intersect => "&",
            };
            ctx.painter().text(
                pos + egui::vec2(10.0, -10.0),
                egui::Align2::LEFT_BOTTOM,
                badge,
                egui::FontId::proportional(16.0),
                ctx.selection_color(),
            );
        }

        // A sample came back: select splats like it.
        if let Some((sample, mode)) = self.arrived.take() {
            let last = LastPick {
                sample,
                mode,
                key: StepKey::new(),
                up: ctx.camera().up_frame * Vec3::Y,
            };
            ctx.select(self.select_step(&last, true));
            self.last = Some(last);
            self.changed = false;
            return;
        }

        // A click samples what's under it: the splats centered near it at
        // any depth (within the depth limit, if set), weighed by how much of
        // each is seen (`Sample::seen`). (The Surface limit would only look
        // at the clicked pixel, which may be a gap between splats.)
        if self.sampling.is_none()
            && !self.previewing
            && can_select
            && pressed
            && !modifiers.alt
            && ctx.response().hovered()
            && let Some(pos) = pointer
        {
            let p = ctx.to_viewport_px(pos);
            let radius = ctx.points_to_px(self.sample_radius);
            self.sampling = Some(Sampling {
                mode: ctx.selection().mode_with(modifiers),
                view: ctx.view().view,
            });
            self.missed = false;
            let depth = ctx.selection().depth;
            ctx.select(SelectionStep {
                depth,
                purpose: StrokeUse::Tool {
                    preview: None,
                    faces: false,
                },
                ..SelectionStep::new(SelectionShape::Capsule { a: p, b: p, radius })
            });
            return;
        }

        // Changed settings select again around the same sample: previewed
        // while a value is dragged, applied when it's let go.
        if (self.changed || self.dragging || self.previewing)
            && (self.previewing || can_select)
            && let Some(last) = &self.last
        {
            let finish = !self.dragging;
            let step = self.select_step(last, finish);
            ctx.select(step);
            self.previewing = !finish;
            self.changed = false;
        }
    }

    fn receive(&mut self, result: StrokeResult<'_>, doc: &Document) -> Option<Named> {
        let StrokeResult::Hits { hits, .. } = result else {
            return None;
        };
        let Sampling { mode, view } = self.sampling.take()?;
        let mut indices = Vec::new();
        for (w, &word) in hits.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let i = w * 32 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if i < doc.states().len() && doc.is_selectable(i) {
                    indices.push(i as u32);
                }
            }
        }
        match Sample::seen(doc, &indices, view) {
            Some(sample) => self.arrived = Some((sample, mode)),
            None => self.missed = true,
        }
        None
    }

    fn deactivate(&mut self) {
        // The app drops an unfinished preview stroke.
        self.previewing = false;
        self.dragging = false;
        self.changed = false;
    }
}
