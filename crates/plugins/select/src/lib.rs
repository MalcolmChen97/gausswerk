//! Box, lasso and brush selection, and clicks with Box and Lasso. Each only
//! describes a screen-space shape; the GPU decides which splats it hits, and
//! the app turns each finished stroke into one undoable selection edit.

use std::sync::Arc;

use glam::Mat4;
use gw_core::{DepthLimit, SelectionMode, SelectionShape};
use gw_plugin_api::egui::{self, Pos2, Rect, Stroke};
use gw_plugin_api::{
    EditorContext, Role, SelectionStep, SharedOptions, Tool, ToolAbout, ToolContext, ToolKey, glam,
    gw_core, icons,
};
use gw_plugin_kit::form;

/// The Selection Tools plugin.
pub struct SelectPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    SelectPlugin
}

impl gw_plugin_api::Plugin for SelectPlugin {
    fn id(&self) -> &str {
        "gausswerk.select"
    }

    fn name(&self) -> &str {
        "Selection Tools"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_tool(BoxSelect::default());
        registry.register_tool(BrushSelect::default());
        registry.register_tool(LassoSelect::default());
    }
}

/// How opaque the inside of the box being dragged is.
const BAND_FILL: f32 = 0.08;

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
        ctx.painter().text(
            pos + egui::vec2(10.0, -10.0),
            egui::Align2::LEFT_BOTTOM,
            badge,
            egui::FontId::proportional(16.0),
            ctx.selection_color(),
        );
    }
}

/// The modifier keys every selection tool takes, for its hint.
const MODE_KEYS: &str = "Shift: add · Ctrl: subtract · Shift+Ctrl: intersect";

/// What a click selects, in the instructions.
const PICK_KEYS: &str = "Click: select the splat seen there · Click again: the one behind it";

/// Whether the left button was just pressed in the viewport to start a selection.
/// Alt + left drag is left to the camera.
fn starts_selection(ctx: &ToolContext<'_>) -> bool {
    ctx.response().hovered()
        && ctx.can_edit()
        && ctx
            .ui()
            .input(|i| i.pointer.primary_pressed() && !i.modifiers.alt)
}

/// A press that moves less than this (in points) before it's released is a
/// click, not a drag.
const CLICK_SLOP: f32 = 4.0;

/// Turns clicks into [`SelectionShape::Click`]: clicking again at about the
/// same spot, with the camera where it was, takes the next splat back.
#[derive(Default)]
struct Clicks {
    /// Where the last click was, the camera then, and how far back it went.
    last: Option<(Pos2, Mat4, u32)>,
}

impl Clicks {
    fn shape(&mut self, ctx: &ToolContext<'_>, pos: Pos2) -> SelectionShape {
        let camera = ctx.view().proj * ctx.view().view;
        let behind = match self.last {
            Some((at, seen_from, behind))
                if at.distance(pos) <= CLICK_SLOP && seen_from == camera =>
            {
                behind + 1
            }
            _ => 0,
        };
        self.last = Some((pos, camera, behind));
        SelectionShape::Click {
            at: ctx.to_viewport_px(pos),
            behind,
        }
    }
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
            mode: ctx.selection().mode_with(modifiers),
            whole_gaussian: ctx.selection().whole_gaussian,
            depth: ctx.selection().depth,
        }
    }

    fn step(&self, shape: SelectionShape, begin: bool, finish: bool) -> SelectionStep {
        SelectionStep {
            mode: self.mode,
            whole_gaussian: self.whole_gaussian,
            depth: self.depth,
            begin,
            finish,
            ..SelectionStep::new(shape)
        }
    }
}

#[derive(Default)]
pub struct BoxSelect {
    /// Start corner and settings of the press in progress, and whether it
    /// has moved far enough to be a drag.
    drag: Option<(Pos2, StrokeSettings, bool)>,
    clicks: Clicks,
}

impl Tool for BoxSelect {
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            // R belongs to the Scale tool (W/E/R); Q is Maya's select key.
            shortcut: Some(egui::Key::Q),
            icon: icons::SELECTION,
            role: Role::Select,
            description: "Selects the splats inside a dragged rectangle.",
            help: "Drag a rectangle to select the splats inside it. Shift adds to the \
                  selection, Ctrl subtracts from it, and both together keep only what's in \
                  both. A click selects the splat seen there, and another click the one \
                  behind it. Q switches between Box, Brush and Lasso Select.",
            keywords: &["rectangle", "marquee"],
            shared_options: SharedOptions::SELECTION,
            order: 0,
            ..ToolAbout::new("box-select", "Box Select")
        }
    }

    fn instructions(&self) -> Option<String> {
        Some(format!("Drag: select in a box · {PICK_KEYS} · {MODE_KEYS}"))
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, primary_down, modifiers) = ctx.ui().input(|i| {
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
            self.drag = Some((start, StrokeSettings::new(ctx, modifiers), false));
        }
        let Some((start, settings, dragging)) = &mut self.drag else {
            if let Some(pos) = ctx.response().hover_pos() {
                draw_badge(ctx, pos, ctx.selection().mode_with(modifiers));
            }
            return;
        };
        let (start, settings) = (*start, *settings);
        let current = pointer.unwrap_or(start);
        *dragging |= current.distance(start) > CLICK_SLOP;
        let finish = !primary_down;
        if !*dragging {
            draw_badge(ctx, current, settings.mode);
            if finish {
                let shape = self.clicks.shape(ctx, start);
                ctx.select(settings.step(shape, true, true));
                self.drag = None;
            }
            return;
        }
        let rect = Rect::from_two_pos(start, current).intersect(ctx.response().rect);
        ctx.painter()
            .rect_filled(rect, 0.0, ctx.selection_color().gamma_multiply(BAND_FILL));
        ctx.painter().rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0, ctx.selection_color()),
            egui::StrokeKind::Inside,
        );
        draw_badge(ctx, current, settings.mode);

        // Re-evaluated every frame (with `begin`) so the preview follows the box.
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
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            // Shared with Box and Lasso: Q again moves on to the next one.
            shortcut: Some(egui::Key::Q),
            icon: icons::CIRCLE_DASHED,
            role: Role::Select,
            description: "Selects the splats painted over with a round brush.",
            help: "Paint over splats to select them. Shift adds to the selection and Ctrl \
                  subtracts from it.",
            keywords: &["circle", "paint selection"],
            shared_options: SharedOptions::SELECTION,
            order: 10,
            ..ToolAbout::new("brush-select", "Brush Select")
        }
    }

    fn save_settings(&self) -> Option<String> {
        Some(self.radius.to_string())
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(radius) = saved.parse::<f32>()
            && radius.is_finite()
            && radius > 0.0
        {
            self.radius = radius;
        }
    }

    fn instructions(&self) -> Option<String> {
        Some(format!("Drag: select by brushing · {MODE_KEYS}"))
    }

    fn keys(&self) -> Vec<ToolKey> {
        vec![ToolKey::new(egui::Key::OpenBracket, "radius").or(egui::Key::CloseBracket)]
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        form::show(ui, |form| {
            form.number_within("Radius", &mut self.radius, 2.0..=300.0)
                .hint("In screen points. [ and ] change it.");
        });
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, primary_down, modifiers, smaller, larger) = ctx.ui().input(|i| {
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
            pointer.filter(|_| ctx.response().contains_pointer() || self.stroke.is_some())
        {
            ctx.painter()
                .circle_stroke(pos, self.radius, Stroke::new(1.5, ctx.selection_color()));
            let mode = self
                .stroke
                .as_ref()
                .map_or_else(|| ctx.selection().mode_with(modifiers), |s| s.settings.mode);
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
    clicks: Clicks,
}

struct LassoStroke {
    /// The path so far, in points.
    points: Vec<Pos2>,
    settings: StrokeSettings,
}

/// A new lasso point is added once the pointer is this far (in points) from the last.
const LASSO_STEP: f32 = 2.0;

impl Tool for LassoSelect {
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            // Shared with Box and Brush: Q again moves on to the next one.
            shortcut: Some(egui::Key::Q),
            icon: icons::LASSO,
            role: Role::Select,
            description: "Selects the splats inside a shape drawn around them.",
            help: "Draw around splats to select them. Shift adds to the selection and Ctrl \
                  subtracts from it. A click selects the splat seen there.",
            keywords: &["freehand", "polygon", "outline"],
            shared_options: SharedOptions::SELECTION,
            order: 20,
            ..ToolAbout::new("lasso-select", "Lasso Select")
        }
    }

    fn instructions(&self) -> Option<String> {
        Some(format!(
            "Drag: select inside the outline drawn · {PICK_KEYS} · {MODE_KEYS}"
        ))
    }

    fn update(&mut self, ctx: &mut ToolContext<'_>) {
        let (pointer, primary_down, modifiers) = ctx.ui().input(|i| {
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
            if let Some(pos) = ctx.response().hover_pos() {
                draw_badge(ctx, pos, ctx.selection().mode_with(modifiers));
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
        ctx.painter().add(egui::Shape::line(
            outline,
            Stroke::new(1.5, ctx.selection_color()),
        ));
        if let Some(&last) = stroke.points.last() {
            draw_badge(ctx, last, stroke.settings.mode);
        }
        if primary_down {
            return;
        }

        // Released: select what's inside, in one step. A click (it never
        // got far from where it started) acts like a click of the box tool.
        let Some(stroke) = self.stroke.take() else {
            return;
        };
        let start = stroke.points[0];
        let click = stroke
            .points
            .iter()
            .all(|p| p.distance(start) <= CLICK_SLOP);
        let shape = if !click {
            let points: Vec<[f32; 2]> = stroke
                .points
                .iter()
                .map(|&p| ctx.to_viewport_px(p))
                .collect();
            SelectionShape::Lasso(Arc::from(points))
        } else {
            self.clicks.shape(ctx, start)
        };
        ctx.select(stroke.settings.step(shape, true, true));
    }

    fn deactivate(&mut self) {
        self.stroke = None;
    }
}
