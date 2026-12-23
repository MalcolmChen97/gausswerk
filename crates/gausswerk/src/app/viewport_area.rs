//! The viewport: where the view is drawn this frame, the left-button
//! press held in it, and the active tool, panel overlays and navigation
//! run there.

use eframe::egui;
use gw_plugin_api::{
    Asker, OverlayContext, PanelKind, ScenePainter, ToolAction, ToolContext, ViewInfo,
};

use super::column::PanelInfo;
use super::command_panel::CommandPanel;
use super::{GausswerkApp, panel_infos};
use crate::theme::Theme;
use crate::viewport;

/// The gap between the viewport's edges and what floats over it, and
/// between those.
pub(super) const EDGE_MARGIN: f32 = 8.0;

/// Shows `area`, placed by a pivot other than its left top, and lays the
/// frame out again at once if it changed size: egui places it with last
/// frame's size, so it would be off for a frame (a rail button would be
/// clicked where it was).
pub(super) fn show_pivoted<R>(
    ctx: &egui::Context,
    area: egui::Area,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let id = area.layer().id;
    let before = ctx.memory(|m| m.area_rect(id)).map(|r| r.size());
    let shown = area.show(ctx, add_contents);
    if before != Some(shown.response.rect.size()) {
        ctx.request_discard("an area over the viewport resized");
    }
    shown
}

/// The instructions' width at most, in points.
const INSTRUCTIONS_WIDTH: f32 = 300.0;

/// Seconds the instructions flash for when a key or click would have
/// changed the scene while editing is paused.
const FLASH: f32 = 0.8;

/// What the viewport keeps between frames, and the places it reserves
/// for the view and what plugins draw in the scene each frame.
pub(super) struct ViewportArea {
    /// Last viewport rectangle, in points.
    pub(super) rect: egui::Rect,
    /// Where the selection bar (or the object bar in its place) is this
    /// frame, if it shows: toasts go above it.
    pub(super) selection_bar: Option<egui::Rect>,
    /// The object the selection lies in, if one holds all of it, and its
    /// name: the selection bar names it.
    pub(super) selection_home:
        gw_plugin_kit::PerEdit<Option<(gw_plugin_api::ActiveObject, String)>>,
    /// The command panel this frame, at the viewport's lower left
    /// (`Rect::NOTHING` for none): the stack at its bottom center moves
    /// aside for it, or rises above it.
    command_rect: egui::Rect,
    /// The rail's right edge this frame.
    pub(super) rail_right: f32,
    /// The left button was held down in the viewport last frame: Escape
    /// then cancels that drag rather than the tool.
    pub(super) press: bool,
    /// Escape cancelled the press still held (or released this frame): the
    /// tool gets [`gw_plugin_api::Tool::cancel_drag`] instead of `update`.
    pub(super) press_cancelled: bool,
    /// The active object's handles had the pointer last frame (it was on
    /// one, or dragging one): the tool sees the viewport as not hovered
    /// ([`gw_plugin_api::Panel::handles`]).
    handles_hot: bool,
    /// The object of the scene a click picks, under the pointer last frame
    /// ([`gw_plugin_api::Panel::pick`]): it keeps the pointer from the tool
    /// too.
    pick_hot: Option<gw_plugin_api::ActiveObject>,
    /// The command with handles whose preview showed last frame: until it's
    /// applied or cancelled, nothing else changes the scene
    /// ([`gw_plugin_api::Busy::preview`]).
    pub(super) preview: Option<String>,
    /// A key or click would have changed the scene while editing is paused
    /// ([`GausswerkApp::refused_edit`]): the instructions flash from the
    /// next time they're drawn.
    pub(super) flash: bool,
    /// When the instructions' flash started (`egui::InputState::time`),
    /// while it lasts.
    pub(super) flash_since: Option<f64>,
    /// Where the splats get drawn this frame.
    pub(super) slot: Option<ViewportSlot>,
    /// What plugins draw in the 3D scene this frame, gathered while the
    /// viewport runs them and drawn with the frame.
    pub(super) scene_painter: ScenePainter,
    /// In the Floating theme, where the viewport is drawn under the whole
    /// window this frame (see [`Theme::floating`]).
    backdrop: Option<Backdrop>,
}

impl Default for ViewportArea {
    fn default() -> Self {
        Self {
            rect: egui::Rect::NOTHING,
            selection_bar: None,
            selection_home: gw_plugin_kit::PerEdit::default(),
            command_rect: egui::Rect::NOTHING,
            rail_right: f32::NEG_INFINITY,
            press: false,
            press_cancelled: false,
            handles_hot: false,
            pick_hot: None,
            preview: None,
            flash: false,
            flash_since: None,
            slot: None,
            scene_painter: ScenePainter::new(1.0),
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

impl ViewportArea {
    /// Where the command panel is this frame, if it shows.
    pub(super) fn command_panel(&self) -> Option<egui::Rect> {
        Some(self.command_rect).filter(egui::Rect::is_positive)
    }

    /// Where something `width` wide goes at the viewport's bottom center, as
    /// its bottom center: on the bottom edge, centered, or as near the center
    /// as fits right of the rails and the command panel, so it lines up with
    /// them; when it doesn't fit there, above the command panel, lined up
    /// with its left edge.
    pub(super) fn stack_anchor(&self, width: f32) -> egui::Pos2 {
        let rect = self.rect;
        let center = rect.center().x;
        let panel = self.command_panel();
        let left = panel
            .map_or(self.rail_right, |p| p.right())
            .max(rect.left());
        let half = width / 2.0 + EDGE_MARGIN;
        if rect.right() - left >= 2.0 * half {
            let x = center.clamp(left + half, rect.right() - half);
            return egui::pos2(x, rect.bottom() - EDGE_MARGIN);
        }
        match panel {
            Some(p) => egui::pos2(p.left() + width / 2.0, p.top() - EDGE_MARGIN),
            None => egui::pos2(center, rect.bottom() - EDGE_MARGIN),
        }
    }

    /// How wide something at the viewport's bottom center can be: from the
    /// rails or the command panel to the right edge, less the margins.
    pub(super) fn bottom_room(&self) -> f32 {
        let left = self
            .command_panel()
            .map_or(self.rail_right, |p| p.right())
            .max(self.rect.left());
        (self.rect.right() - left - 2.0 * EDGE_MARGIN).max(0.0)
    }

    /// Where toasts `width` wide stack up from: above the selection bar,
    /// lined up with it, or else where the bar would be.
    pub(super) fn toasts_anchor(&self, width: f32) -> egui::Pos2 {
        match self.selection_bar {
            Some(bar) => egui::pos2(bar.center().x, bar.top() - EDGE_MARGIN),
            None => self.stack_anchor(width),
        }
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
    pub(super) fn render_rect(&self) -> egui::Rect {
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
    pub(super) fn viewport_ui(&mut self, ui: &mut egui::Ui) {
        let response = viewport::allocate(ui);
        let rect = response.rect;
        self.viewport.rect = rect;
        self.viewport.selection_bar = None;
        self.viewport.command_rect = egui::Rect::NOTHING;
        let bars = self.toolbars(ui.ctx(), rect);
        self.viewport.rail_right = bars.rail_right;
        self.viewport.track_press(ui, &response);
        self.viewport.paint_background(ui, self.appearance.theme);
        if self.render_state.is_some() && self.session.document().is_none() {
            self.welcome(ui, rect);
            return;
        }
        if self.render_state.is_none() || self.session.document().is_none() {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                &self.toasts.status,
                egui::FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
            return;
        }
        self.viewport.reserve_slot(ui);
        self.viewport.scene_painter = ScenePainter::new(ui.ctx().pixels_per_point());
        self.plugin_overlays(ui, rect);
        self.draw_origin_axes(ui.painter(), rect);
        self.view_cube(ui, rect.with_min_y(bars.view_bar_bottom));

        let tool_active = self.tool.active.is_some() || self.axes.editing;
        viewport::navigate(
            ui,
            &response,
            &mut self.camera,
            tool_active,
            &mut self.navigation,
            &mut self.walk,
            self.session.document(),
        );
        self.viewport_menu(&response);
        self.instructions(ui.ctx(), rect);
        self.viewport.command_rect = self.command_panel(ui.ctx(), rect);
        self.selection_bar(ui.ctx(), rect);
        self.object_bar(ui.ctx(), rect);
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
        self.run_handles(ui, &response);
        self.run_picks(ui, &response);
    }

    /// The camera's matrices for the viewport `rect`.
    pub(super) fn view_info(&self, rect: egui::Rect) -> ViewInfo {
        ViewInfo {
            view: self.camera.view_matrix(),
            proj: self
                .camera
                .projection_matrix(rect.width() / rect.height().max(1.0)),
        }
    }

    /// Lets the sections of the active object draw and drag its handles
    /// ([`gw_plugin_api::Panel::handles`]), after the tool, so they're
    /// over what it drew; notes whether they have the pointer, which keeps
    /// it from the tool next frame.
    fn run_handles(&mut self, ui: &egui::Ui, response: &egui::Response) {
        self.viewport.handles_hot = false;
        // A command with handles owns the pointer.
        if self.command_panel.tool_command().is_some() {
            return;
        }
        let busy = self.busy();
        let camera = self.camera_focus();
        let view = self.view_info(response.rect);
        let painter = ui.painter_at(response.rect);
        let mut hot = false;
        for (i, panel) in self.registry.panels_mut().iter_mut().enumerate() {
            let PanelKind::Section(section) = panel.about().kind else {
                continue;
            };
            let Some(mut editor) =
                self.session
                    .context(busy.clone(), camera, &mut self.frame_actions)
            else {
                return;
            };
            if !section
                .applies_to
                .object(editor.active_object(), editor.document())
            {
                continue;
            }
            editor.set_asker(Some(Asker::Panel(i)));
            let mut ctx = ToolContext::new(
                ui,
                response,
                &painter,
                &self.viewport.scene_painter,
                view,
                editor,
            );
            hot |= panel.handles(&mut ctx);
        }
        self.viewport.handles_hot = hot;
    }

    /// Picks the object of the scene under the pointer ([`Panel::pick`]):
    /// while one is in reach, the pointer is a hand, and a click (not with
    /// Alt, which focuses) makes it the active object. While a button is
    /// held, the object stays as it was at the press, so a press on one is
    /// its click's, and a drag from elsewhere passing over one is the tool's.
    ///
    /// [`Panel::pick`]: gw_plugin_api::Panel::pick
    fn run_picks(&mut self, ui: &egui::Ui, response: &egui::Response) {
        let held = ui.input(|i| i.pointer.any_down()) || response.drag_stopped();
        if !held {
            self.viewport.pick_hot = self.object_under(ui, response);
        }
        let Some(object) = self.viewport.pick_hot else {
            return;
        };
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let alt = ui.input(|i| i.modifiers.alt);
        if response.clicked() && !alt && self.session.shared.active_object != Some(object) {
            self.set_active_object(object);
        }
    }

    /// The nearest object of the scene within [`PICK_REACH`] of the pointer
    /// that a panel says is under it, unless the handles or a command with
    /// handles have the pointer.
    ///
    /// [`PICK_REACH`]: gw_plugin_api::PICK_REACH
    fn object_under(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
    ) -> Option<gw_plugin_api::ActiveObject> {
        if self.viewport.handles_hot
            || self.command_panel.tool_command().is_some()
            || !response.hovered()
        {
            return None;
        }
        let pos = response.hover_pos()?;
        let doc = self.session.document()?;
        let rect = response.rect;
        let painter = ui.painter_at(rect);
        let view = self.view_info(rect);
        let camera = self.camera_focus();
        let ctx = OverlayContext::new(
            doc,
            &painter,
            &self.viewport.scene_painter,
            rect,
            (view, camera),
        )
        .with_selection_color(self.appearance.selection_color());
        self.registry
            .panels_mut()
            .iter_mut()
            .filter_map(|panel| panel.pick(&ctx, pos))
            .filter(|(_, distance)| *distance <= gw_plugin_api::PICK_REACH)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(object, _)| object)
    }

    /// Runs the active tool (or the axes editor in its place) in the
    /// viewport, keeping its actions for when every panel has been drawn.
    fn run_tool(&mut self, ui: &mut egui::Ui, response: &egui::Response) {
        let rect = response.rect;
        // The tool's own preview doesn't stop it.
        let busy = self.tool_busy();
        self.viewport.preview = None;
        let camera = self.camera_focus();
        if self.tool.active.is_none() && !self.axes.editing {
            return;
        }
        let painter = ui.painter_at(rect);
        let view = self.view_info(rect);
        // While the active object's handles or an object to pick have the
        // pointer, the tool sees the viewport as not hovered, pressed or
        // dragged.
        let quiet;
        let response = if self.viewport.handles_hot || self.viewport.pick_hot.is_some() {
            let mut r = response.clone();
            r.flags = egui::response::Flags::ENABLED;
            r.interact_pointer_pos_or_nan = egui::Pos2::NAN;
            quiet = r;
            &quiet
        } else {
            response
        };
        // The tool's actions are kept apart first, to see whether it is
        // previewing a transform (which panels then show next frame).
        let mut actions = Vec::new();
        // The axes editor asks for nothing.
        let asker = self
            .tool
            .active
            .filter(|_| !self.axes.editing)
            .map(Asker::Tool);
        let Some(mut editor) = self.session.context(busy, camera, &mut actions) else {
            return;
        };
        editor.set_asker(asker);
        // While the local axes are edited, their gizmo takes the tool's place.
        // `dyn Tool` lets either one be used through the same reference.
        // (Disjoint field borrows: the tool comes from `registry`, or is the
        // axes editor, while the context borrows `document` and the settings.)
        let tool: &mut dyn gw_plugin_api::Tool = match self.tool.active {
            _ if self.axes.editing => &mut self.axes.editor,
            Some(i) => self.registry.tools_mut()[i].as_mut(),
            None => return,
        };
        let mut ctx = ToolContext::new(
            ui,
            response,
            &painter,
            &self.viewport.scene_painter,
            view,
            editor,
        );
        if self.viewport.press_cancelled {
            tool.cancel_drag(&mut ctx);
        } else {
            tool.update(&mut ctx);
        }
        let previewed = || {
            actions.iter().filter_map(|a| match a {
                ToolAction::Preview(edit) => Some(edit.clone()),
                _ => None,
            })
        };
        let previews = previewed().next().is_some();
        self.tool.next_preview = self
            .session
            .document()
            .and_then(|doc| gw_core::Preview::of(doc, previewed()).motion)
            .map(|m| m.delta);
        self.frame_actions.extend(actions);
        if previews
            && let Some(i) = self.command_panel.tool_command()
            && self.tool.active == Some(i)
            && !self.axes.editing
        {
            self.viewport.preview = Some(self.registry.tools_mut()[i].about().name.to_owned());
        }
    }

    /// Whether the sections show: the column does, with no page open in
    /// their place.
    fn sections_shown(&self) -> bool {
        self.column_shown() && self.command_panel.page().is_none()
    }

    /// Draws the splats as they are again once the panel that colored them
    /// isn't open: a panel's colors are a preview of what it would do, and
    /// nothing else would take them back (undo doesn't see them).
    pub(super) fn drop_closed_panels_colors(&mut self) {
        let Some(i) = self.session.shared.splat_colors_panel else {
            return;
        };
        let sections_shown = self.sections_shown();
        let open = panel_infos(&mut self.registry)
            .get(i)
            .is_some_and(|panel| panel_open(panel, sections_shown, &self.command_panel));
        if !open {
            self.session.shared.splat_colors = None;
            self.session.shared.splat_colors_panel = None;
        }
    }

    /// Lets every panel, then every tool that isn't running, draw over the
    /// viewport ([`gw_plugin_api::Panel::viewport_overlay`],
    /// [`gw_plugin_api::Tool::viewport_overlay`]).
    fn plugin_overlays(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        let Some(doc) = self.session.document() else {
            return;
        };
        let painter = ui.painter_at(rect);
        let view = self.view_info(rect);
        let camera = self.camera_focus();
        let mut ctx = OverlayContext::new(
            doc,
            &painter,
            &self.viewport.scene_painter,
            rect,
            (view, camera),
        )
        .with_selection_color(self.appearance.selection_color());
        let sections_shown = self.sections_shown();
        let infos = panel_infos(&mut self.registry);
        for (panel, info) in self.registry.panels_mut().iter_mut().zip(&infos) {
            let open = panel_open(info, sections_shown, &self.command_panel);
            // `with_open` takes the context by value; the assignment hands
            // it back to `ctx`.
            ctx = ctx.with_open(open);
            panel.viewport_overlay(&ctx);
        }
        ctx = ctx.with_open(true);
        // While the local axes are edited, their gizmo runs instead of the
        // active tool, so that tool draws its overlay too.
        let running = self.tool.active.filter(|_| !self.axes.editing);
        for (i, tool) in self.registry.tools_mut().iter_mut().enumerate() {
            if Some(i) != running {
                tool.viewport_overlay(&ctx);
            }
        }
    }

    /// The instructions ([`Self::instruction`]) in the lower right corner
    /// of `rect`: the tool's name, a line about its state if it has one,
    /// then a row per gesture or key, the key first. Bare text with a
    /// shadow, over whatever is under it, not a card: they are hints, and
    /// the selection bar may cover them where the bottom edge is short of
    /// room. While they flash, an outline marks them.
    fn instructions(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        let heading = self.instruction_heading();
        let text = self.instruction(ctx);
        let (lines, keys) = instruction_rows(&text);
        let paused = self.paused();
        let flash = self.flash_strength(ctx);
        let style = ctx.global_style();
        let warn = style.visuals.warn_fg_color;
        let mut frame = egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 6))
            .corner_radius(style.visuals.window_corner_radius);
        if flash > 0.0 {
            frame = frame.stroke(egui::Stroke::new(2.0, warn.gamma_multiply(flash)));
        }
        let area = egui::Area::new(egui::Id::new("instructions"))
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(rect.right_bottom() - egui::vec2(EDGE_MARGIN, EDGE_MARGIN))
            .constrain_to(rect)
            .interactable(false);
        show_pivoted(ctx, area, |ui| {
            // An area offers what it had last frame: room to grow into.
            ui.set_max_size(rect.size());
            frame.show(ui, |ui| {
                ui.set_max_width(INSTRUCTIONS_WIDTH);
                ui.spacing_mut().item_spacing.y = 3.0;
                if let Some(paused) = &paused {
                    shadowed(ui, egui::RichText::new(paused).color(warn), true);
                }
                shadowed(ui, egui::RichText::new(heading).strong(), true);
                for line in lines {
                    shadowed(ui, line, true);
                }
                instruction_keys(ui, &keys);
            });
        });
    }

    /// How strongly the instructions flash now, 1 when it starts down to 0
    /// (none): it starts when [`ViewportArea::flash`] was set.
    fn flash_strength(&mut self, ctx: &egui::Context) -> f32 {
        let now = ctx.input(|i| i.time);
        if std::mem::take(&mut self.viewport.flash) {
            self.viewport.flash_since = Some(now);
        }
        let Some(since) = self.viewport.flash_since else {
            return 0.0;
        };
        let left = 1.0 - (now - since) as f32 / FLASH;
        if left > 0.0 {
            ctx.request_repaint();
            left
        } else {
            self.viewport.flash_since = None;
            0.0
        }
    }

    /// The keys while flying or walking (the heading says which), and how
    /// to switch.
    pub(super) fn navigation_instruction(&self) -> String {
        let text = if self.walk.enabled {
            format!(
                "WASD: walk · Space: jump · Ctrl: crouch · E: take off · Wheel: player size \
                 ({:.3} units per meter) · Tab: fly",
                self.walk.settings.units_per_meter
            )
        } else {
            "WASD: fly · Q / E: down / up · Wheel: speed · Tab: walk".to_owned()
        };
        // The note says what just happened: under the heading.
        match self.walk.note() {
            Some(note) => format!("{note} · {text}"),
            None => text,
        }
    }
}

/// The instructions' `text` split at its " · ": the lines about the tool's
/// state, and the rest as (key, what it does) for those written "key: what".
pub(super) fn instruction_rows(text: &str) -> (Vec<&str>, Vec<(&str, &str)>) {
    let mut lines = Vec::new();
    let mut keys = Vec::new();
    for part in text.split(" · ") {
        match part.split_once(": ") {
            // A key or gesture names a few words at most.
            Some((key, action)) if key.split(' ').count() <= 4 => keys.push((key, action)),
            _ => lines.push(part),
        }
    }
    (lines, keys)
}

/// The (key, what it does) rows: the keys in a column as wide as the
/// widest, each at the top of its row, so a description wrapping onto a
/// second line is read with its own key, not the next.
fn instruction_keys(ui: &mut egui::Ui, keys: &[(&str, &str)]) {
    let key_text = |key: &str| egui::RichText::new(key).monospace();
    let column = keys
        .iter()
        .map(|(key, _)| {
            egui::WidgetText::from(key_text(key))
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::TextStyle::Body,
                )
                .size()
                .x
        })
        .fold(0.0, f32::max);
    for (key, action) in keys {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let key_ui = |ui: &mut egui::Ui| {
                ui.set_min_width(column);
                shadowed(ui, key_text(key), false);
            };
            ui.allocate_ui_with_layout(
                egui::vec2(column, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                key_ui,
            );
            shadowed(ui, *action, true);
        });
    }
}

/// Text with a soft shadow round it, readable over light and dark parts of
/// the scene alike without a card behind it; wrapped if `wrap`.
fn shadowed(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>, wrap: bool) -> egui::Response {
    let text: egui::WidgetText = text.into();
    let name = text.text().to_owned();
    let galley = text.into_galley(
        ui,
        Some(if wrap {
            egui::TextWrapMode::Wrap
        } else {
            egui::TextWrapMode::Extend
        }),
        ui.available_width(),
        egui::TextStyle::Body,
    );
    let (rect, response) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &name));
    if ui.is_rect_visible(rect) {
        // Dark round light text, light round dark (the light themes).
        let visuals = ui.visuals();
        let shadow = if visuals.dark_mode {
            egui::Color32::from_black_alpha(150)
        } else {
            egui::Color32::from_white_alpha(170)
        };
        let painter = ui.painter();
        // A point all round and a little more below: a blur of sorts.
        let offsets = [
            (-1.0, -1.0),
            (0.0, -1.0),
            (1.0, -1.0),
            (-1.0, 0.0),
            (1.0, 0.0),
            (-1.0, 1.0),
            (0.0, 1.0),
            (1.0, 1.0),
            (0.0, 2.0),
            (1.0, 2.0),
        ];
        for (x, y) in offsets {
            painter.galley_with_override_text_color(
                rect.min + egui::vec2(x, y),
                galley.clone(),
                shadow,
            );
        }
        painter.galley(rect.min, galley, visuals.text_color());
    }
    response
}

/// Whether `panel` is open ([`OverlayContext::is_open`]): a section while
/// the sections show, a page while it's open in their place, a command
/// while its panel shows.
fn panel_open(panel: &PanelInfo, sections_shown: bool, command_panel: &CommandPanel) -> bool {
    if panel.is_section() {
        sections_shown
    } else {
        command_panel.is_open(&panel.id)
    }
}
