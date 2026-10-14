//! Box and brush selection. Both only describe screen-space shapes; the GPU
//! decides which splats they hit, and the app turns each finished stroke into
//! one undoable selection command.

use gw_core::{SelectionMode, SelectionShape};
use gw_plugin_api::egui::{self, Color32, Pos2, Rect, Stroke};
use gw_plugin_api::{SelectionStep, Tool, ToolContext};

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

/// Whether the left button was just pressed in the viewport to start a selection.
/// Alt + left drag is left to the camera.
fn starts_selection(ctx: &ToolContext<'_>) -> bool {
    ctx.response.hovered()
        && !ctx.selection_busy
        && ctx
            .ui
            .input(|i| i.pointer.primary_pressed() && !i.modifiers.alt)
}

#[derive(Default)]
pub struct BoxSelect {
    /// Start corner and mode of the drag in progress.
    drag: Option<(Pos2, SelectionMode, bool)>,
}

impl Tool for BoxSelect {
    fn name(&self) -> &str {
        "Box Select"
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
            let mode = ctx.selection.mode_with(modifiers);
            self.drag = Some((start, mode, ctx.selection.whole_gaussian));
        }
        let Some((start, mode, whole_gaussian)) = self.drag else {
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
        draw_badge(ctx, current, mode);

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
        ctx.select(SelectionStep {
            shape,
            mode,
            whole_gaussian,
            begin: true,
            finish,
        });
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
    mode: SelectionMode,
    whole_gaussian: bool,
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

    fn uses_selection_settings(&self) -> bool {
        true
    }

    fn shortcut(&self) -> Option<egui::Key> {
        Some(egui::Key::B)
    }

    fn options_ui(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::Slider::new(&mut self.radius, 2.0..=300.0).text("Radius ([ / ])"));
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
                .map_or_else(|| ctx.selection.mode_with(modifiers), |s| s.mode);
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
                mode: ctx.selection.mode_with(modifiers),
                whole_gaussian: ctx.selection.whole_gaussian,
            };
            ctx.select(SelectionStep {
                shape: SelectionShape::Capsule { a: p, b: p, radius },
                mode: stroke.mode,
                whole_gaussian: stroke.whole_gaussian,
                begin: true,
                finish: false,
            });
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
            ctx.select(SelectionStep {
                shape: SelectionShape::Capsule {
                    a: stroke.last,
                    b: p,
                    radius,
                },
                mode: stroke.mode,
                whole_gaussian: stroke.whole_gaussian,
                begin: false,
                finish,
            });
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
