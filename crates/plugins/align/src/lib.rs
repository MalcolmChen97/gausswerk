//! Aligning the selection (or the active layer) to the rest of the scene
//! from matching point pairs: click a point on the subject, then the same
//! spot on the reference, three or more times; Align moves, turns and
//! scales the subject so the pairs meet as well as they can
//! ([`gw_core::align::fit_pairs`]).

use glam::Vec3;
use gw_core::align::{FitError, MIN_PAIRS, PairFit, fit_pairs};
use gw_core::{Edit, LayerChange};
use gw_plugin_api::egui::{self, Color32, Pos2, Stroke};
use gw_plugin_api::{
    Answer, CommandAction, EditorContext, Notice, RequestId, Role, Tool, ToolAbout, ToolContext,
    ToolKey, glam, gw_core, icons,
};
use gw_plugin_kit::SurfacePicker;
use gw_plugin_kit::form::{self, Form};
use gw_plugin_kit::overlay::{HANDLE_REACH, label, to_screen};
use gw_plugin_kit::widgets::{format_length, from_color32};

/// The Align plugin.
pub struct AlignPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    AlignPlugin
}

impl gw_plugin_api::Plugin for AlignPlugin {
    fn id(&self) -> &str {
        "gausswerk.align"
    }

    fn name(&self) -> &str {
        "Align"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(AlignTool::default());
    }
}

const SUBJECT: Color32 = Color32::from_rgb(255, 150, 50);
const REFERENCE: Color32 = Color32::from_rgb(80, 200, 255);

/// Which half of a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Subject,
    Reference,
}

impl Side {
    fn color(self) -> Color32 {
        match self {
            Self::Subject => SUBJECT,
            Self::Reference => REFERENCE,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::Reference => "reference",
        }
    }
}

/// A point on the subject and the matching one on the reference, in world
/// space. Only the last pair can still miss its reference point.
#[derive(Clone, Copy, Debug)]
struct Pair {
    subject: Vec3,
    reference: Option<Vec3>,
}

impl Pair {
    fn point(&self, side: Side) -> Option<Vec3> {
        match side {
            Side::Subject => Some(self.subject),
            Side::Reference => self.reference,
        }
    }

    fn get(&self, side: Side) -> Option<Vec3> {
        match side {
            Side::Subject => Some(self.subject),
            Side::Reference => self.reference,
        }
    }

    fn set(&mut self, side: Side, p: Vec3) {
        match side {
            Side::Subject => self.subject = p,
            Side::Reference => self.reference = Some(p),
        }
    }
}

/// A point being dragged to a new place.
#[derive(Clone, Copy, Debug)]
struct Drag {
    pair: usize,
    side: Side,
    /// Where the point was, to put it back if the drag is cancelled.
    from: Vec3,
    /// The button is up; waiting for the pick at the cursor's last place.
    released: bool,
}

pub struct AlignTool {
    pairs: Vec<Pair>,
    picker: SurfacePicker,
    drag: Option<Drag>,
    /// Also scale the subject (else only turn and move it).
    with_scale: bool,
    /// While picking, show only the side being clicked on (layer subjects).
    isolate: bool,
    /// Show the subject moved by the fit. Clicks wait meanwhile: they would
    /// land on the moved subject.
    preview: bool,
    /// The fit of the complete pairs, as of the last `update`.
    fit: Option<Result<PairFit, FitError>>,
    /// What the subject is, for the options bar: set in `update`, which has
    /// the document.
    subject: String,
    subject_is_layer: bool,
    /// The document's scale, for lengths in the options bar.
    units_per_meter: Option<f32>,
    /// The pair whose button in the options bar is hovered.
    highlighted: Option<usize>,
    /// What the last Align did.
    note: Option<String>,
    /// A point was under the cursor last frame: Backspace is for it, not
    /// for deleting the selection.
    point_hovered: bool,
    /// Backspace was pressed with a point under the cursor (taken in
    /// `claim_keys`).
    backspace: bool,
}

impl Default for AlignTool {
    fn default() -> Self {
        Self {
            pairs: Vec::new(),
            picker: SurfacePicker::default(),
            drag: None,
            with_scale: true,
            isolate: false,
            preview: false,
            fit: None,
            subject: String::new(),
            subject_is_layer: true,
            units_per_meter: None,
            highlighted: None,
            note: None,
            point_hovered: false,
            backspace: false,
        }
    }
}

impl AlignTool {
    /// The side the next click goes to.
    fn next_side(&self) -> Side {
        match self.pairs.last() {
            Some(Pair {
                reference: None, ..
            }) => Side::Reference,
            _ => Side::Subject,
        }
    }

    fn complete_pairs(&self) -> (Vec<Vec3>, Vec<Vec3>) {
        self.pairs
            .iter()
            .filter_map(|p| Some((p.subject, p.reference?)))
            .unzip()
    }

    fn refit(&mut self) {
        let (subject, reference) = self.complete_pairs();
        self.fit = (!subject.is_empty()).then(|| fit_pairs(&subject, &reference, self.with_scale));
    }

    fn ok_fit(&self) -> Option<&PairFit> {
        self.fit.as_ref().and_then(|f| f.as_ref().ok())
    }

    /// Where a point is drawn: subject points move with the preview.
    fn shown_point(&self, pair: &Pair, side: Side) -> Option<Vec3> {
        let p = pair.point(side)?;
        match (side, self.preview, self.ok_fit()) {
            (Side::Subject, true, Some(fit)) => Some(fit.motion.point(p)),
            _ => Some(p),
        }
    }

    /// The point drawn nearest to `pos`, within [`HANDLE_REACH`].
    fn point_at(&self, ctx: &ToolContext<'_>, pos: Pos2) -> Option<(usize, Side)> {
        let mut best = None;
        let mut best_distance = HANDLE_REACH;
        for (i, pair) in self.pairs.iter().enumerate() {
            for side in [Side::Subject, Side::Reference] {
                let Some(dot) = self
                    .shown_point(pair, side)
                    .and_then(|p| to_screen(&ctx.view(), ctx.response().rect, p))
                else {
                    continue;
                };
                let distance = dot.distance(pos);
                if distance <= best_distance {
                    best = Some((i, side));
                    best_distance = distance;
                }
            }
        }
        best
    }

    fn align(&mut self, ctx: &mut EditorContext<'_>) {
        let Some(fit) = self.ok_fit() else {
            return;
        };
        if let Some(why) = ctx.why_no_edit() {
            self.note = Some(why);
            return;
        }
        let motion = fit.motion;
        let error = format_length(fit.rms, ctx.document().units_per_meter());
        ctx.commit_transform(motion.matrix(), "Align");
        // Done with them; undo then undoes the alignment, not a point.
        self.pairs.clear();
        self.drag = None;
        self.picker.moved();
        let mut note = format!("Turned by {:.2}°, error {error}", motion.angle_degrees());
        if self.with_scale {
            note += &format!(", scaled by {:.4}", motion.scale);
        }
        self.note = Some(note);
    }

    /// Moves the dragged point to the surface under the cursor, and ends
    /// the drag once the button is up and the last pick is in.
    fn follow_drag(&mut self, ctx: &ToolContext<'_>) {
        let Some(drag) = &mut self.drag else {
            return;
        };
        if ctx.response().drag_stopped() {
            drag.released = true;
        }
        let drag = *drag;
        if let Some(p) = self.picker.hover()
            && let Some(pair) = self.pairs.get_mut(drag.pair)
        {
            pair.set(drag.side, p);
        }
        if drag.released && self.picker.settled() {
            self.drag = None;
        }
    }

    /// Shows only the side being picked on, when the subject is a layer.
    fn isolate(&self, ctx: &mut ToolContext<'_>) {
        if !self.isolate || self.preview || !self.subject_is_layer {
            return;
        }
        let side = self.drag.map_or_else(|| self.next_side(), |d| d.side);
        let active = ctx.document().active_layer();
        let hidden: Vec<_> = ctx
            .document()
            .layers()
            .iter()
            .enumerate()
            .filter(|(i, layer)| layer.is_shown() && ((*i == active) == (side == Side::Reference)))
            .map(|(i, _)| i)
            .collect();
        for layer in hidden {
            let change = LayerChange::Visible(false);
            ctx.preview(Edit::ChangeLayer { layer, change });
        }
    }

    fn draw(&self, ctx: &ToolContext<'_>, hovered: Option<(usize, Side)>) {
        let screen = |p: Vec3| to_screen(&ctx.view(), ctx.response().rect, p);
        let units = ctx.document().units_per_meter();
        let fit = self.ok_fit();
        for (i, pair) in self.pairs.iter().enumerate() {
            let subject = self.shown_point(pair, Side::Subject).and_then(screen);
            let reference = self.shown_point(pair, Side::Reference).and_then(screen);
            if let (Some(a), Some(b)) = (subject, reference) {
                ctx.painter().add(egui::Shape::dashed_line(
                    &[a, b],
                    Stroke::new(1.0, Color32::from_white_alpha(160)),
                    4.0,
                    3.0,
                ));
            }
            // Where the fit takes the subject point, by its reference point.
            if !self.preview
                && let (Some(fit), Some(reference)) = (fit, reference)
                && let Some(moved) = screen(fit.motion.point(pair.subject))
            {
                ctx.painter()
                    .line_segment([moved, reference], Stroke::new(1.0, SUBJECT));
                ctx.painter()
                    .circle_stroke(moved, 3.0, Stroke::new(1.0, SUBJECT));
            }
            let lit = self.highlighted == Some(i) || hovered.is_some_and(|(h, _)| h == i);
            for (side, dot) in [(Side::Subject, subject), (Side::Reference, reference)] {
                let Some(dot) = dot else {
                    continue;
                };
                ctx.painter().circle_filled(dot, 4.5, side.color());
                if lit {
                    ctx.painter()
                        .circle_stroke(dot, 7.0, Stroke::new(1.5, Color32::WHITE));
                }
                // Previewed, the subject's points sit on the reference's.
                if self.preview && side == Side::Subject {
                    continue;
                }
                let mut text = (i + 1).to_string();
                if side == Side::Reference
                    && let Some(r) = fit.and_then(|f| self.residual(f, i))
                {
                    text += &format!("  {}", format_length(r, units));
                }
                let offset = egui::vec2(8.0 + 3.5 * text.len() as f32, -12.0);
                label(ctx.painter(), dot + offset, &text);
            }
        }
        // The pair a click would finish.
        if self.drag.is_none()
            && let Some(Pair {
                subject,
                reference: None,
            }) = self.pairs.last()
            && let (Some(a), Some(b)) = (screen(*subject), self.picker.hover().and_then(screen))
        {
            ctx.painter()
                .line_segment([a, b], Stroke::new(1.0, REFERENCE.gamma_multiply(0.6)));
        }
        let color = self
            .drag
            .map_or_else(|| self.next_side(), |d| d.side)
            .color();
        self.picker.draw(ctx, color);
    }

    /// The fit's residual for pair `i`, which counts among the complete
    /// pairs (all but maybe the last).
    fn residual(&self, fit: &PairFit, i: usize) -> Option<f32> {
        self.pairs[i].reference?;
        fit.residuals.get(i).copied()
    }
}

impl AlignTool {
    fn options(&mut self, form: &mut Form) {
        form.row(|form| {
            form.swatch(&self.subject, from_color32(SUBJECT)).hint(
                "The subject, which Align moves: the selection, or the active layer if \
                 nothing is selected.",
            );
            form.swatch("Reference", from_color32(REFERENCE))
                .hint("What the subject is aligned to: everything else.");
        });
        form.checkbox("Preview", &mut self.preview)
            .hint("Show the subject aligned, without changing it yet.");
        let not_a_layer = (!self.subject_is_layer)
            .then_some("Only when aligning a whole layer (nothing selected)");
        form.checkbox("Isolate", &mut self.isolate)
            .hint(
                "While placing points, show only the side being clicked on: the subject layer, \
                 or everything else.",
            )
            .unless(not_a_layer);
        let scale = form
            .checkbox("Scale", &mut self.with_scale)
            .hint("Also scale the subject to fit; off, it is only turned and moved.");
        if scale.changed() {
            self.refit();
        }

        // A button per pair, to remove it; hovering one marks its points.
        self.highlighted = None;
        let mut remove = None;
        if !self.pairs.is_empty() {
            form.wrapped_row(|form| {
                form.text("Pairs");
                for (i, pair) in self.pairs.iter().enumerate() {
                    let dots = if pair.reference.is_some() { "" } else { "…" };
                    let button = form
                        .button(format!("{}{dots} {}", i + 1, icons::X))
                        .hint(format!("Remove pair {}", i + 1));
                    if button.hovered() {
                        self.highlighted = Some(i);
                    }
                    if button.clicked() {
                        remove = Some(i);
                    }
                }
            });
        }
        if let Some(i) = remove {
            self.pairs.remove(i);
            self.drag = None;
            self.highlighted = None;
            self.refit();
        }
    }
}

impl Tool for AlignTool {
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            icon: icons::GIT_DIFF,
            role: Role::Transform,
            description: "Moves, turns and scales one part to fit another, from pairs of matching points.",
            help: "Fits one scan to another. Click a spot on the part to move, then the \
                  same spot on the part it should match, for three or more pairs. A \
                  preview shows the fit before it's applied.",
            keywords: &["register", "match", "point pairs", "fit"],
            order: 30,
            ..ToolAbout::new("align", "Align")
        }
    }

    fn instructions(&self) -> Option<String> {
        if self.preview {
            return Some("Previewing. Turn Preview off to place or move points.".into());
        }
        let n = self.pairs.len() + usize::from(self.next_side() == Side::Subject);
        Some(format!(
            "Next, point {n} on the {} · Click: place it · Drag a point: move it · Ctrl+click a \
             point: remove its pair",
            self.next_side().name()
        ))
    }

    /// Backspace is taken (in `claim_keys`) only with a point under the
    /// cursor, but listed throughout, so the instruction line doesn't flicker.
    fn keys(&self) -> Vec<ToolKey> {
        if self.preview {
            return Vec::new();
        }
        vec![
            ToolKey::new(egui::Key::Backspace, "remove the pair under the cursor").claimed(),
            ToolKey::undo("last point"),
        ]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        form::show(ui, |form| self.options(form));
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let complete = self.pairs.iter().filter(|p| p.reference.is_some()).count();
        let missing = MIN_PAIRS.saturating_sub(complete);
        let why_not = match &self.fit {
            Some(Ok(_)) => ctx.why_no_edit(),
            Some(Err(FitError::TooFewPairs)) | None => Some(format!(
                "Place {missing} more pair{}: a point on the subject, then the same spot on \
                 the reference.",
                if missing == 1 { "" } else { "s" }
            )),
            Some(Err(e)) => Some(format!("Can't align: {e}. Spread the points out.")),
        };
        // How well the pairs fit once aligned.
        let outcome = self.ok_fit().map_or_else(String::new, |fit| {
            format!("Error {}", format_length(fit.rms, self.units_per_meter))
        });
        Some(CommandAction {
            hint: "Move, turn and scale the subject so the pairs meet; the error is how far \
                   apart they stay (root mean square)"
                .into(),
            why_not,
            outcome,
            ..CommandAction::new("Align")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        self.align(ctx);
        if let Some(note) = self.note.take() {
            ctx.notify(Notice::Done, format!("Aligned: {note}"));
        }
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        self.subject = if ctx.target().is_selection() {
            format!("selection ({})", ctx.target().describe())
        } else {
            ctx.document()
                .layers()
                .get(ctx.document().active_layer())
                .map_or_else(String::new, |l| l.name.clone())
        };
        self.subject_is_layer = !ctx.target().is_selection();
        self.units_per_meter = ctx.document().units_per_meter();

        // Not while typing into a field elsewhere.
        let backspace = std::mem::take(&mut self.backspace);
        let (pointer, modifiers) = ctx.ui().input(|i| (i.pointer.latest_pos(), i.modifiers));
        self.refit();

        let editable = !self.preview;
        let hovered = pointer
            .filter(|_| editable && ctx.response().contains_pointer())
            .and_then(|p| self.point_at(ctx, p));
        self.point_hovered = hovered.is_some();
        let remove =
            hovered.filter(|_| backspace || (ctx.response().clicked() && modifiers.command));
        if let Some((i, _)) = remove {
            self.pairs.remove(i);
            self.note = None;
        } else if editable {
            if self.drag.is_none()
                && ctx.response().drag_started_by(egui::PointerButton::Primary)
                && !modifiers.alt
                && let Some(origin) = ctx.ui().input(|i| i.pointer.press_origin())
                && let Some((pair, side)) = self.point_at(ctx, origin)
                && let Some(from) = self.pairs.get(pair).and_then(|p| p.get(side))
            {
                self.drag = Some(Drag {
                    pair,
                    side,
                    from,
                    released: false,
                });
            }
            if let Some((point, _)) = self.picker.update(ctx)
                && self.drag.is_none()
            {
                match self.pairs.last_mut() {
                    Some(
                        pair @ Pair {
                            reference: None, ..
                        },
                    ) => pair.reference = Some(point),
                    _ => self.pairs.push(Pair {
                        subject: point,
                        reference: None,
                    }),
                }
                self.note = None;
                if self.isolate {
                    // The other side shows now: find what's under the cursor.
                    self.picker.moved();
                }
            }
            self.follow_drag(ctx);
        }
        self.refit();

        if self.preview {
            // The hovered point is on the subject as it was, or on nothing
            // once it moves: find it again when the preview ends.
            self.picker.moved();
            if let Some(fit) = self.ok_fit() {
                let moved = ctx.target().moved(fit.motion.matrix());
                ctx.preview(moved);
            }
        }
        self.isolate(ctx);
        self.draw(ctx, hovered);
    }

    /// Backspace removes the pair of the point under the cursor; elsewhere
    /// it's the app's (Delete Selected).
    fn claim_keys(&mut self, ctx: &egui::Context) {
        if self.point_hovered && !self.preview {
            self.backspace |=
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace));
        }
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _ctx: &mut EditorContext<'_>) {
        self.picker.answered(id, &answer);
    }

    fn deactivate(&mut self) {
        self.picker.reset();
        self.drag = None;
        self.point_hovered = false;
    }

    fn cancel_drag(&mut self, ctx: &mut ToolContext<'_>) {
        if let Some(drag) = self.drag.take()
            && let Some(pair) = self.pairs.get_mut(drag.pair)
        {
            pair.set(drag.side, drag.from);
        }
        self.picker.reset();
        // What `update` shows, without the pointer.
        self.refit();
        if self.preview
            && let Some(fit) = self.ok_fit()
        {
            let moved = ctx.target().moved(fit.motion.matrix());
            ctx.preview(moved);
        }
        self.isolate(ctx);
        self.draw(ctx, None);
    }

    fn cancel(&mut self) -> bool {
        let had = !self.pairs.is_empty();
        self.pairs.clear();
        self.picker.reset();
        self.drag = None;
        self.note = None;
        had
    }

    /// Undo takes back the last point while there are any.
    fn undo(&mut self) -> bool {
        self.drag = None;
        match self.pairs.last_mut() {
            Some(pair) if pair.reference.is_some() => pair.reference = None,
            Some(_) => {
                self.pairs.pop();
            }
            None => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_alternate_between_subject_and_reference() {
        let mut tool = AlignTool::default();
        assert_eq!(tool.next_side(), Side::Subject);
        tool.pairs.push(Pair {
            subject: Vec3::ZERO,
            reference: None,
        });
        assert_eq!(tool.next_side(), Side::Reference);
        tool.pairs[0].reference = Some(Vec3::X);
        assert_eq!(tool.next_side(), Side::Subject);
        // Undo takes back the reference point, then the pair.
        assert!(tool.undo());
        assert_eq!(tool.next_side(), Side::Reference);
        assert!(tool.undo());
        assert!(tool.pairs.is_empty());
        assert!(!tool.undo());
    }
}
