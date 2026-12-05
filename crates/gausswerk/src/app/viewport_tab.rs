//! The viewport: where the view is drawn this frame, the left-button
//! press held in it, and the active tool, panel overlays and navigation
//! run there.

use eframe::egui;
use gw_plugin_api::{Asker, OverlayContext, ScenePainter, ToolAction, ToolContext, ViewInfo};

use super::GausswerkApp;
use crate::theme::Theme;

/// The gap between the viewport's bottom edge and its instruction line, and
/// between that and the selection bar.
pub(super) const EDGE_MARGIN: f32 = 8.0;
use crate::viewport;

/// What the viewport keeps between frames, and the places it reserves
/// for the view each frame.
pub(super) struct ViewportTab {
    /// Last viewport rectangle, in points.
    pub(super) rect: egui::Rect,
    /// The top of what's at the viewport's bottom edge (the instruction
    /// line, the selection bar) last frame: toasts and the job's tray go
    /// above it.
    free_bottom: f32,
    /// The left button was held down in the viewport last frame: Escape
    /// then cancels that drag rather than the tool.
    pub(super) press: bool,
    /// Escape cancelled the press still held (or released this frame): the
    /// tool gets [`gw_plugin_api::Tool::cancel_drag`] instead of `update`.
    pub(super) press_cancelled: bool,
    /// Where the splats get drawn this frame.
    pub(super) slot: Option<ViewportSlot>,
    /// In the Floating theme, where the viewport is drawn under the whole
    /// window this frame (see [`Theme::floating`]).
    backdrop: Option<Backdrop>,
}

impl Default for ViewportTab {
    fn default() -> Self {
        Self {
            rect: egui::Rect::NOTHING,
            free_bottom: f32::INFINITY,
            press: false,
            press_cancelled: false,
            slot: None,
            backdrop: None,
        }
    }
}

/// Where the splats get drawn this frame: `slot`, a shape reserved in
/// `painter` under the tool overlays, filled in once every panel has had its
/// say. The view is the viewport `rect`'s, drawn into `render_rect` (all
/// of the window in the Floating theme, else `rect` itself).
pub(super) struct ViewportSlot {
    pub(super) painter: egui::Painter,
    pub(super) slot: egui::layers::ShapeIdx,
    pub(super) rect: egui::Rect,
    pub(super) render_rect: egui::Rect,
}

/// The Floating theme's viewport under the whole window: shape slots
/// reserved before any panel is drawn, so the panels draw over them, for
/// the background (`gradient`) and the scene. `rect` is the window's.
struct Backdrop {
    painter: egui::Painter,
    gradient: egui::layers::ShapeIdx,
    scene: egui::layers::ShapeIdx,
    rect: egui::Rect,
}

impl ViewportTab {
    /// The viewport above its instruction line and selection bar.
    pub(super) fn free_rect(&self) -> egui::Rect {
        let mut rect = self.rect;
        rect.max.y = rect.max.y.min(self.free_bottom);
        rect
    }

    /// In the Floating theme, reserves the view's place under the whole
    /// window: call before any panel is drawn, so they draw over it.
    pub(super) fn reserve_backdrop(&mut self, ui: &egui::Ui, floating: bool) {
        self.backdrop = floating.then(|| {
            let painter = ui.painter().clone();
            Backdrop {
                gradient: painter.add(egui::Shape::Noop),
                scene: painter.add(egui::Shape::Noop),
                rect: ui.max_rect(),
                painter,
            }
        });
    }

    fn track_press(&mut self, ui: &egui::Ui, response: &egui::Response) {
        let (primary_down, primary_released, alt) = ui.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.modifiers.alt,
            )
        });
        // Alt + left drag orbits: Escape then isn't about the tool's drag.
        self.press = primary_down && !alt && response.is_pointer_button_down_on();
        // Over once the button is up, after the frame it went up in (whose
        // release would otherwise be a click).
        self.press_cancelled &= primary_down || primary_released;
    }

    /// Where the view is drawn: under the whole window in the Floating
    /// theme (its slots reserved before the panels), else in its own area.
    fn render_rect(&self) -> egui::Rect {
        self.backdrop.as_ref().map_or(self.rect, |b| b.rect)
    }

    /// The background behind splats (the scene renderer paints the same
    /// over it when it draws meshes or an environment).
    fn paint_background(&self, ui: &egui::Ui, theme: Theme) {
        let render_rect = self.render_rect();
        let (bottom, top) = theme.viewport_background();
        let color = |[r, g, b]: [u8; 3]| egui::Color32::from_rgb(r, g, b);
        let mut gradient = egui::Mesh::default();
        gradient.colored_vertex(render_rect.left_top(), color(top));
        gradient.colored_vertex(render_rect.right_top(), color(top));
        gradient.colored_vertex(render_rect.right_bottom(), color(bottom));
        gradient.colored_vertex(render_rect.left_bottom(), color(bottom));
        gradient.add_triangle(0, 1, 2);
        gradient.add_triangle(0, 2, 3);
        match &self.backdrop {
            Some(backdrop) => backdrop.painter.set(backdrop.gradient, gradient),
            None => {
                ui.painter().add(gradient);
            }
        }
    }

    /// Reserves the splats' place under any tool overlays; the shape is
    /// filled in once every panel has had its say this frame.
    fn reserve_slot(&mut self, ui: &egui::Ui) {
        let (painter, slot) = match &self.backdrop {
            Some(backdrop) => (backdrop.painter.clone(), backdrop.scene),
            None => (ui.painter().clone(), ui.painter().add(egui::Shape::Noop)),
        };
        self.slot = Some(ViewportSlot {
            painter,
            slot,
            rect: self.rect,
            render_rect: self.render_rect(),
        });
    }
}

impl GausswerkApp {
    pub(super) fn viewport_tab(&mut self, ui: &mut egui::Ui) {
        self.toolbars(ui);
        // In the Floating theme the gap under the options bar, which shows
        // the scene, is the viewport's too: a drag can start there.
        let gap = if self.theme.floating() {
            f32::from(Theme::floating_gap())
        } else {
            0.0
        };
        let response = viewport::allocate(ui, gap);
        let rect = response.rect;
        self.viewport.rect = rect;
        self.viewport.free_bottom = rect.bottom();
        self.viewport.track_press(ui, &response);
        self.viewport.paint_background(ui, self.theme);
        if self.render_state.is_some() && self.document.is_none() {
            self.welcome(ui, rect);
            return;
        }
        if self.render_state.is_none() || self.document.is_none() {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                &self.status,
                egui::FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
            return;
        }
        self.viewport.reserve_slot(ui);
        self.scene_painter = ScenePainter::new(ui.ctx().pixels_per_point());
        self.plugin_overlays(ui, rect);
        self.draw_origin_axes(ui.painter(), rect);
        self.view_cube(ui, rect);

        let tool_active = self.active_tool.is_some() || self.target.editing_axes;
        viewport::navigate(
            ui,
            &response,
            &mut self.camera,
            tool_active,
            &mut self.navigation,
            &mut self.walk,
            self.document.as_deref(),
        );
        self.viewport_menu(&response);
        let line = self.instruction_line(ui.ctx(), rect);
        self.viewport.free_bottom = self.selection_bar(ui.ctx(), rect, line);
        if !self.walk.navigating && self.walk.rescaled && self.commit_units_per_meter() {
            self.walk.rescaled = false;
        }
        // A middle click (or Alt + click, its stand-in) focuses on what's
        // under the cursor, whatever tool is active. Tools leave Alt + click
        // alone.
        let alt = ui.input(|i| i.modifiers.alt);
        if (response.clicked_by(egui::PointerButton::Middle) || (response.clicked() && alt))
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.request_focus(pos, ui.ctx().pixels_per_point());
        }
        self.run_tool(ui, &response);
    }

    /// Runs the active tool (or the axes editor in its place) in the
    /// viewport, keeping its actions for when every panel has been drawn.
    fn run_tool(&mut self, ui: &mut egui::Ui, response: &egui::Response) {
        let rect = response.rect;
        let busy = self.busy();
        let camera = self.camera_focus();
        let (Some(doc), Some(target)) = (&self.document, self.target.frame) else {
            return;
        };
        if self.active_tool.is_none() && !self.target.editing_axes {
            return;
        }
        let painter = ui.painter_at(rect);
        let view = ViewInfo {
            view: self.camera.view_matrix(),
            proj: self
                .camera
                .projection_matrix(rect.width() / rect.height().max(1.0)),
        };
        // The tool's actions are kept apart first, to see whether it is
        // previewing a transform (which panels then show next frame).
        let mut actions = Vec::new();
        // The axes editor asks for nothing.
        let asker = self
            .active_tool
            .filter(|_| !self.target.editing_axes)
            .map(Asker::Tool);
        let mut editor = self.shared.context(doc, busy, target, camera, &mut actions);
        editor.set_asker(asker);
        // While the local axes are edited, their gizmo takes the tool's place.
        // `dyn Tool` lets either one be used through the same reference.
        // (Disjoint field borrows: the tool comes from `registry`, or is the
        // axes editor, while the context borrows `document` and the settings.)
        let tool: &mut dyn gw_plugin_api::Tool = match self.active_tool {
            _ if self.target.editing_axes => &mut self.target.axes_editor,
            Some(i) => self.registry.tools_mut()[i].as_mut(),
            None => return,
        };
        let mut ctx = ToolContext::new(ui, response, &painter, &self.scene_painter, view, editor);
        if self.viewport.press_cancelled {
            tool.cancel_drag(&mut ctx);
        } else {
            tool.update(&mut ctx);
        }
        self.next_tool_preview = actions.iter().find_map(|a| match a {
            ToolAction::PreviewTransform(delta) => Some(*delta),
            _ => None,
        });
        self.frame_actions.extend(actions);
    }

    /// Lets every panel, then every tool that isn't running, draw over the
    /// viewport ([`gw_plugin_api::Panel::viewport_overlay`],
    /// [`gw_plugin_api::Tool::viewport_overlay`]).
    fn plugin_overlays(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        let Some(doc) = &self.document else {
            return;
        };
        let painter = ui.painter_at(rect);
        let view = ViewInfo {
            view: self.camera.view_matrix(),
            proj: self
                .camera
                .projection_matrix(rect.width() / rect.height().max(1.0)),
        };
        let mut ctx = OverlayContext::new(doc, &painter, &self.scene_painter, rect, view);
        let sections_shown = self.column_shown() && self.dialogs.current().is_none();
        for panel in self.registry.panels_mut() {
            // A section is open while the sections show, a command or a
            // page while it's open in their place.
            let open = if panel.in_properties() && !panel.is_dialog() {
                sections_shown
            } else {
                self.dialogs.is_open(panel.title())
            };
            // `with_open` takes the context by value; the assignment hands
            // it back to `ctx`.
            ctx = ctx.with_open(open);
            panel.viewport_overlay(&ctx);
        }
        ctx = ctx.with_open(true);
        // While the local axes are edited, their gizmo runs instead of the
        // active tool, so that tool draws its overlay too.
        let running = self.active_tool.filter(|_| !self.target.editing_axes);
        for (i, tool) in self.registry.tools_mut().iter_mut().enumerate() {
            if Some(i) != running {
                tool.viewport_overlay(&ctx);
            }
        }
    }

    /// The instruction line at the bottom of `rect`: what the active tool
    /// does with the mouse and keys ([`Self::instruction`]). Returns its top.
    fn instruction_line(&mut self, ctx: &egui::Context, rect: egui::Rect) -> f32 {
        let text = self.instruction(ctx);
        let shown = egui::Area::new(egui::Id::new("instruction line"))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(rect.center_bottom() - egui::vec2(0.0, EDGE_MARGIN))
            .constrain_to(rect)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill.gamma_multiply(0.85))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 3))
                    .show(ui, |ui| {
                        ui.set_max_width(rect.width() - 6.0 * EDGE_MARGIN);
                        ui.add(egui::Label::new(text).truncate());
                    });
            });
        shown.response.rect.top()
    }

    /// Which way right-drag moves, and how to switch, while navigating.
    pub(super) fn navigation_instruction(&self) -> String {
        let text = if self.walk.enabled {
            format!(
                "Walk · Tab: fly · E: take off · Space: jump · Ctrl: crouch · Wheel: player size \
                 ({:.3} units per meter)",
                self.walk.settings.units_per_meter
            )
        } else {
            "Fly · WASD: move · Q/E: down/up · Wheel: speed · Tab: walk".to_owned()
        };
        match self.walk.note() {
            Some(note) => format!("{text} · {note}"),
            None => text,
        }
    }
}
