//! Box and brush selection. Both only describe screen-space shapes; the GPU
//! decides which splats they hit, and the app turns each finished stroke into
//! one undoable selection command.

use std::sync::Arc;

use gw_core::{DepthLimit, SelectionMode, SelectionShape};
use gw_plugin_api::egui::{self, Color32, Pos2, Rect, Stroke};
use gw_plugin_api::{SelectionStep, StrokeUse, Tool, ToolContext, ToolGroup, icons, widgets};

const OUTLINE: Color32 = Color32::from_rgb(255, 200, 30);

/// A short symbol for the mode, drawn next to the cursor.
fn mode_badge(mode: SelectionMode) -> &'static str {
    match mode {
        SelectionMode::Set => "",
        SelectionMode::Add => "+",
        SelectionMode::Subtract => "−",
        // egui's default font has no "∩".
        SelectionMode::Intersect => "&",
    }
}

fn draw_badge(ctx: &ToolContext<'_>, pos: Pos2, mode: SelectionMode) {
    let badge = mode_badge(mode);
    if !badge.is_empty() {
        ctx.painter.text(
            pos + egui::vec2(10.0, -10.0),
            egui::Align2::LEFT_BOTTOM,
            badge,
            egui::FontId::proportional(16.0),
            OUTLINE,
        );
    }
}

/// The modifier keys every selection tool takes, for its hint.
const MODE_KEYS: &str = "Shift: add · Ctrl: subtract · Shift+Ctrl: intersect";

/// Whether the left button was just pressed in the viewport to start a selection.
/// Alt + left drag is left to the camera.
fn starts_selection(ctx: &ToolContext<'_>) -> bool {
    ctx.response.hovered()
        && !ctx.selection_busy
        && ctx.running_job.is_none()
        && ctx
            .ui
            .input(|i| i.pointer.primary_pressed() && !i.modifiers.alt)
}

/// The shared selection settings as they were when a stroke started: they
/// stay the same for the whole stroke.
#[derive(Clone, Copy)]
struct StrokeSettings {
    mode: SelectionMode,
    whole_gaussian: bool,
    depth: DepthLimit,
}

impl StrokeSettings {
    fn new(ctx: &ToolContext<'_>, modifiers: egui::Modifiers) -> Self {
        Self {
            mode: ctx.selection.mode_with(modifiers),
            whole_gaussian: ctx.selection.whole_gaussian,
            depth: ctx.selection.depth,
        }
    }

    fn step(&self, shape: SelectionShape, begin: bool, finish: bool) -> SelectionStep {
        SelectionStep {
            shape,
            mode: self.mode,
            whole_gaussian: self.whole_gaussian,
            depth: self.depth,
            begin,
            finish,
            purpose: StrokeUse::Select,
            label: None,
            amend: None,
        }
    }
}

#[derive(Default)]
pub struct BoxSelect {
    /// Start corner and settings of the drag in progress.
    drag: Option<(Pos2, StrokeSettings)>,
}

impl Tool for BoxSelect {
    fn name(&self) -> &str {
        "Box Select"
    }

    fn icon(&self) -> &str {
        icons::SELECTION
    }

    fn group(&self) -> ToolGroup {
        ToolGroup::Select
    }

    fn hint(&self) -> Option<String> {
        Some(format!("Drag a box · Click: pick · {MODE_KEYS}"))
    }

    fn uses_selection_settings(&self) -> bool {
        true
    }

    fn shortcut(&self) -> Option<egui::Key> {
        // R belongs to the Scale tool (W/E/R); Q is Maya's select key.
        Some(egui::Key::Q)
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, primary_down, modifiers) = ctx.ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_down(),
                i.modifiers,
            )
        });

        if self.drag.is_none()
            && starts_selection(ctx)
            && let Some(start) = pointer
        {
            self.drag = Some((start, StrokeSettings::new(ctx, modifiers)));
        }
        let Some((start, settings)) = self.drag else {
            if let Some(pos) = ctx.response.hover_pos() {
                draw_badge(ctx, pos, ctx.selection.mode_with(modifiers));
            }
            return;
        };
        let current = pointer.unwrap_or(start);
        let rect = Rect::from_two_pos(start, current).intersect(ctx.response.rect);
        ctx.painter
            .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(255, 200, 30, 20));
        ctx.painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, OUTLINE),
            egui::StrokeKind::Inside,
        );
        draw_badge(ctx, current, settings.mode);

        // Re-evaluated every frame (with `begin`) so the preview follows the box.
        // A click without dragging is a zero-size box: with "whole Gaussian" it
        // picks what is under the cursor, and in Set mode it clears the selection.
        let finish = !primary_down;
        // Built before `ctx.select`: that call borrows `ctx` mutably (through
        // `DerefMut`) before its arguments are evaluated.
        let shape = SelectionShape::Rect {
            min: ctx.to_viewport_px(rect.min),
            max: ctx.to_viewport_px(rect.max),
        };
        ctx.select(settings.step(shape, true, finish));
        if finish {
            self.drag = None;
        }
    }

    fn deactivate(&mut self) {
        self.drag = None;
    }
}

pub struct BrushSelect {
    /// Brush radius in points.
    pub radius: f32,
    stroke: Option<BrushStroke>,
}

struct BrushStroke {
    /// Last brush position in viewport pixels.
    last: [f32; 2],
    settings: StrokeSettings,
}

impl Default for BrushSelect {
    fn default() -> Self {
        Self {
            radius: 25.0,
            stroke: None,
        }
    }
}

impl Tool for BrushSelect {
    fn name(&self) -> &str {
        "Brush Select"
    }

    fn icon(&self) -> &str {
        icons::CIRCLE_DASHED
    }

    fn group(&self) -> ToolGroup {
        ToolGroup::Select
    }

    fn hint(&self) -> Option<String> {
        Some(format!("Drag to brush · [ / ]: radius · {MODE_KEYS}"))
    }

    fn uses_selection_settings(&self) -> bool {
        true
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::B)
    }

    fn options_ui(&mut self, ui: &mut egui::Ui) {
        widgets::value_field(ui, &mut self.radius, 2.0..=300.0, "Radius")
            .on_hover_text("In screen points. [ and ] change it.");
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, primary_down, modifiers, smaller, larger) = ctx.ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_down(),
                i.modifiers,
                i.key_pressed(egui::Key::OpenBracket),
                i.key_pressed(egui::Key::CloseBracket),
            )
        });
        if smaller {
            self.radius = (self.radius / 1.25).max(2.0);
        }
        if larger {
            self.radius = (self.radius * 1.25).min(300.0);
        }

        if let Some(pos) =
            pointer.filter(|p| ctx.response.rect.contains(*p) || self.stroke.is_some())
        {
            ctx.painter
                .circle_stroke(pos, self.radius, Stroke::new(1.5, OUTLINE));
            let mode = self
                .stroke
                .as_ref()
                .map_or_else(|| ctx.selection.mode_with(modifiers), |s| s.settings.mode);
            draw_badge(ctx, pos + egui::vec2(self.radius * 0.7, 0.0), mode);
        }

        let radius = ctx.points_to_px(self.radius);
        if self.stroke.is_none()
            && starts_selection(ctx)
            && let Some(pos) = pointer
        {
            let p = ctx.to_viewport_px(pos);
            let stroke = BrushStroke {
                last: p,
                settings: StrokeSettings::new(ctx, modifiers),
            };
            let shape = SelectionShape::Capsule { a: p, b: p, radius };
            ctx.select(stroke.settings.step(shape, true, false));
            self.stroke = Some(stroke);
            return;
        }

        let Some(stroke) = &mut self.stroke else {
            return;
        };
        let p = pointer.map_or(stroke.last, |pos| ctx.to_viewport_px(pos));
        let finish = !primary_down;
        // Each step covers the path since the last frame, so fast strokes leave no gaps.
        if finish || p != stroke.last {
            let shape = SelectionShape::Capsule {
                a: stroke.last,
                b: p,
                radius,
            };
            ctx.select(stroke.settings.step(shape, false, finish));
            stroke.last = p;
        }
        if finish {
            self.stroke = None;
        }
    }

    fn deactivate(&mut self) {
        self.stroke = None;
    }
}

/// Freehand selection: drag around what to select.
#[derive(Default)]
pub struct LassoSelect {
    stroke: Option<LassoStroke>,
}

struct LassoStroke {
    /// The path so far, in points.
    points: Vec<Pos2>,
    settings: StrokeSettings,
}

/// A new lasso point is added once the pointer is this far (in points) from the last.
const LASSO_STEP: f32 = 2.0;

impl Tool for LassoSelect {
    fn name(&self) -> &str {
        "Lasso Select"
    }

    fn icon(&self) -> &str {
        icons::LASSO
    }

    fn group(&self) -> ToolGroup {
        ToolGroup::Select
    }

    fn hint(&self) -> Option<String> {
        Some(format!("Drag around what to select · {MODE_KEYS}"))
    }

    fn uses_selection_settings(&self) -> bool {
        true
    }

    fn shortcut(&self) -> Option<egui::Key> {
        // L is Lock, F frames the scene.
        Some(egui::Key::G)
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, primary_down, modifiers) = ctx.ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_down(),
                i.modifiers,
            )
        });
        if self.stroke.is_none()
            && starts_selection(ctx)
            && let Some(start) = pointer
        {
            self.stroke = Some(LassoStroke {
                points: vec![start],
                settings: StrokeSettings::new(ctx, modifiers),
            });
        }
        let Some(stroke) = &mut self.stroke else {
            if let Some(pos) = ctx.response.hover_pos() {
                draw_badge(ctx, pos, ctx.selection.mode_with(modifiers));
            }
            return;
        };
        if let Some(pos) = pointer
            && stroke
                .points
                .last()
                .is_none_or(|last| last.distance(pos) >= LASSO_STEP)
        {
            stroke.points.push(pos);
        }
        // The path, closed back to its start.
        let mut outline = stroke.points.clone();
        outline.push(stroke.points[0]);
        ctx.painter
            .add(egui::Shape::line(outline, Stroke::new(1.5, OUTLINE)));
        if let Some(&last) = stroke.points.last() {
            draw_badge(ctx, last, stroke.settings.mode);
        }
        if primary_down {
            return;
        }

        // Released: select what's inside, in one step. A click (too few
        // points to enclose anything) acts like a click of the box tool.
        let Some(stroke) = self.stroke.take() else {
            return;
        };
        let shape = if stroke.points.len() >= 3 {
            let points: Vec<[f32; 2]> = stroke
                .points
                .iter()
                .map(|&p| ctx.to_viewport_px(p))
                .collect();
            SelectionShape::Lasso(Arc::from(points))
        } else {
            let p = ctx.to_viewport_px(stroke.points[0]);
            SelectionShape::Rect { min: p, max: p }
        };
        ctx.select(stroke.settings.step(shape, true, true));
    }

    fn deactivate(&mut self) {
        self.stroke = None;
    }
}
