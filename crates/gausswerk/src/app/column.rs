//! The column at the viewport's right, which the app draws as one card in
//! two parts with a divider between them. On top, the outliner: the Layers
//! panel's tree of layers and mesh nodes, with the active object's header
//! under it ([`outliner`]). It's as tall as what it shows, between
//! [`OUTLINER_MIN`] and [`OUTLINER_MAX_SHARE`] of the column, until the
//! divider is dragged. Below, the context area, which holds one thing at a
//! time:
//!
//! - the active object's sections, by default (`properties.rs`);
//! - the open command: a dialog panel ([`gw_plugin_api::Panel::is_dialog`])
//!   under its title, with its footer (`dialogs.rs`);
//! - a page: a panel that's neither a section nor a dialog, or the history,
//!   opened from the Window menu or the palette under its title.
//!
//! There are no layouts to arrange: what the context area shows follows the
//! active object and what was opened. While the panels are hidden, the open
//! command or page floats as a window instead (`dialogs.rs`).

use eframe::egui;
use gw_plugin_api::{Asker, CameraFocus, PanelCategory, icons};

use gw_render::Projection;

use super::{GausswerkApp, panel_infos};

/// The least height of the outliner part when it fits its content, so an
/// empty scene isn't a sliver, in points.
const OUTLINER_MIN: f32 = 140.0;
/// The most of the column the outliner part takes when it fits its
/// content; past it the tree scrolls.
const OUTLINER_MAX_SHARE: f32 = 0.6;
/// The least height of the divider's grip, in points.
const GRIP: f32 = 8.0;

/// What the context area holds instead of the sections, or floats while
/// the panels are hidden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// The undo history.
    History,
    /// A plugin panel, by title: a command (a dialog) or a page of its own.
    Panel(String),
}

impl Page {
    pub fn title(&self) -> &str {
        match self {
            Self::History => "History",
            Self::Panel(title) => title,
        }
    }

    /// Shown before its title in the Window menu and the palette.
    pub fn icon<'a>(&self, panels: &'a [PanelInfo]) -> &'a str {
        match self {
            Self::History => icons::CLOCK_COUNTER_CLOCKWISE,
            Self::Panel(title) => panels
                .iter()
                .find(|p| p.title == *title)
                .map_or(PanelCategory::Other.icon(), |p| p.icon.as_str()),
        }
    }

    /// The Window menu's group.
    pub fn category(&self, panels: &[PanelInfo]) -> PanelCategory {
        match self {
            Self::History => PanelCategory::Edit,
            Self::Panel(title) => panels
                .iter()
                .find(|p| p.title == *title)
                .map_or(PanelCategory::Other, |p| p.category),
        }
    }
}

/// A plugin panel's title and what it is for.
#[derive(Clone, Debug)]
pub struct PanelInfo {
    pub title: String,
    pub category: PanelCategory,
    /// It's a command, opened on its own ([`gw_plugin_api::Panel::is_dialog`]).
    pub dialog: bool,
    /// It's a section of the active object, shown in the context area
    /// ([`gw_plugin_api::Panel::in_properties`]). Never true for a dialog.
    pub section: bool,
    /// [`gw_plugin_api::Panel::icon`].
    pub icon: String,
}

impl PanelInfo {
    /// Neither a section nor a dialog.
    fn is_page(&self) -> bool {
        !self.dialog && !self.section
    }
}

/// Whether `title` is a panel that opens as a command.
pub fn is_dialog(panels: &[PanelInfo], title: &str) -> bool {
    panels.iter().any(|p| p.title == title && p.dialog)
}

/// Whether `title` is a panel shown as a section.
pub fn is_section(panels: &[PanelInfo], title: &str) -> bool {
    panels.iter().any(|p| p.title == title && p.section)
}

/// The panel at the column's top: the first scene panel that's neither a
/// section nor a dialog (the Layers panel).
pub fn outliner(panels: &[PanelInfo]) -> Option<&str> {
    panels
        .iter()
        .find(|p| p.category == PanelCategory::Scene && p.is_page())
        .map(|p| p.title.as_str())
}

/// What can be opened as a page: the history, then the panels that are
/// neither sections, dialogs nor the outliner, in registration order.
pub fn pages(panels: &[PanelInfo]) -> Vec<Page> {
    let outliner = outliner(panels);
    let mut pages = vec![Page::History];
    pages.extend(
        panels
            .iter()
            .filter(|p| p.is_page() && Some(p.title.as_str()) != outliner)
            .map(|p| Page::Panel(p.title.clone())),
    );
    pages
}

/// The column's own state; what the context area holds is
/// [`super::dialogs::Dialogs`].
#[derive(Default)]
pub struct Column {
    /// The outliner part's height as the divider was dragged to; `None`: it
    /// fits its content. Kept between sessions.
    pub dragged: Option<f32>,
    /// The outliner part's height that shows all of its content, as
    /// measured when it was last drawn.
    fits: f32,
    /// The height of a command's footer when it was last drawn, which its
    /// body leaves room for (the footer is drawn after the body, so that the
    /// action's state is the body's of this frame).
    footer: f32,
    /// Where the divider was last drawn, for tests to drag it.
    #[cfg(test)]
    pub divider: Option<egui::Rect>,
}

impl GausswerkApp {
    /// Whether the column is shown: while the panels aren't hidden.
    pub(super) fn column_shown(&self) -> bool {
        !self.panels_hidden
    }

    /// The column: the outliner part, the divider, the context area.
    pub(super) fn column_ui(&mut self, ui: &mut egui::Ui) {
        let panels = panel_infos(&mut self.registry);
        let rect = ui.available_rect_before_wrap();
        // One card: the parts draw on its background, a line between them.
        let card = self.theme.card_frame(ui.style());
        ui.painter()
            .rect_filled(rect, card.corner_radius, card.fill);
        let total = rect.height();
        let mut context = rect;
        if let Some(outliner) = outliner(&panels).map(str::to_owned) {
            let (min, max) = (OUTLINER_MIN.min(total * 0.5), total * OUTLINER_MAX_SHARE);
            let height = self
                .column
                .dragged
                .unwrap_or(self.column.fits)
                .clamp(min, max);
            let part = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), height));
            let fitting = self.column.dragged.is_none();
            let fits = self.outliner_part(ui, part, max.max(height), fitting, &outliner);
            // Nested scroll areas size themselves to what they held last
            // frame, so the fit takes a few frames to settle.
            if (fits - self.column.fits).abs() > 0.5 {
                ui.ctx().request_repaint();
            }
            self.column.fits = fits;
            let divider =
                egui::Rect::from_x_y_ranges(rect.x_range(), part.bottom()..=part.bottom() + 1.0);
            self.divider(ui, divider, height, (min, max));
            #[cfg(test)]
            {
                self.column.divider = Some(divider);
            }
            context.min.y = divider.bottom();
        }
        let frame = egui::Frame::NONE.inner_margin(egui::Margin {
            top: 8,
            ..egui::Margin::same(10)
        });
        ui.scope_builder(egui::UiBuilder::new().max_rect(context), |ui| {
            frame.show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                match self.dialogs.current().cloned() {
                    Some(page) => self.page_ui(ui, &page),
                    None => {
                        egui::ScrollArea::vertical()
                            .id_salt("sections")
                            .auto_shrink(false)
                            .show(ui, |ui| self.properties_tab(ui));
                    }
                }
            });
        });
        ui.advance_cursor_after_rect(rect);
    }

    /// The outliner part in `rect`. While `fitting` it to its content, the
    /// panel is laid out as tall as the part may grow (`max_height`), and
    /// drawn clipped to it: what it takes then is what it needs, rather than
    /// what it was given (its tree's scroll area fills the room it gets).
    /// Returns the height that would show all of it.
    fn outliner_part(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        max_height: f32,
        fitting: bool,
        outliner: &str,
    ) -> f32 {
        let margin = egui::Margin {
            bottom: 8,
            ..egui::Margin::same(10)
        };
        let body = rect - margin;
        let mut laid = body;
        if fitting {
            laid.max.y += (max_height - rect.height()).max(0.0);
        }
        let used = ui
            .scope_builder(egui::UiBuilder::new().max_rect(laid), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(body));
                self.plugin_panel_tab(ui, outliner);
                ui.min_rect().height()
            })
            .inner;
        used + margin.sum().y
    }

    /// The divider under the outliner part, a hairline across the card:
    /// dragging it sets the part's height (within `range`), double-clicking
    /// fits it to its content again.
    fn divider(&mut self, ui: &mut egui::Ui, rect: egui::Rect, height: f32, range: (f32, f32)) {
        let grip = rect.expand2(egui::vec2(0.0, ((GRIP - rect.height()) / 2.0).max(0.0)));
        let response = ui.interact(
            grip,
            egui::Id::new("column divider"),
            egui::Sense::click_and_drag(),
        );
        // In the accent while it's under the pointer.
        let stroke = if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            egui::Stroke::new(1.5, ui.visuals().selection.stroke.color)
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke
        };
        ui.painter()
            .hline(rect.x_range().shrink(10.0), rect.center().y, stroke);
        let response = response.on_hover_text("Drag to resize · Double-click: fit the tree");
        if response.double_clicked() {
            self.column.dragged = None;
        } else if response.dragged() {
            let dragged = self.column.dragged.unwrap_or(height) + response.drag_delta().y;
            self.column.dragged = Some(dragged.clamp(range.0, range.1));
        }
    }

    /// The open command or page in the context area, under its title and
    /// with × to close it; a command with its footer.
    fn page_ui(&mut self, ui: &mut egui::Ui, page: &Page) {
        let title = page.title().to_owned();
        let command = self.panel_action(&title).is_some();
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui
                    .add(egui::Button::new(icons::X).frame(false))
                    .on_hover_text("Close (Esc)")
                    .clicked();
            });
        });
        ui.add_space(4.0);
        let footer = if command { self.column.footer } else { 0.0 };
        egui::ScrollArea::vertical()
            .id_salt(("page", &title))
            .max_height((ui.available_height() - footer).max(0.0))
            .auto_shrink(false)
            .show(ui, |ui| self.page_body(ui, page));
        if command {
            let top = ui.cursor().top();
            close |= self.dialog_footer(ui, &title);
            let height = ui.cursor().top() - top;
            // The body made room for the footer as it was: lay the frame out
            // again with its new height rather than show it cut off.
            if (height - self.column.footer).abs() > 0.5 {
                self.column.footer = height;
                ui.ctx()
                    .request_discard("a command's footer changed height");
            }
        }
        // Enter is for the command drawn this frame, if any.
        self.dialogs.apply_key = false;
        if close {
            self.dialogs.close_open();
            // What it drew over the viewport goes (`OverlayContext::is_open`).
            ui.ctx().request_repaint();
        }
    }

    /// What `page` shows, in the context area or a window.
    pub(super) fn page_body(&mut self, ui: &mut egui::Ui, page: &Page) {
        match page {
            Page::History => self.history_tab(ui),
            Page::Panel(title) => self.plugin_panel_tab(ui, title),
        }
    }

    pub(super) fn camera_focus(&self) -> CameraFocus {
        CameraFocus {
            target: self.camera.target,
            distance: self.camera.distance,
            // `to_y_up` turns the scene's up axis to +Y; its inverse turns +Y to it.
            up_frame: self.camera.up.to_y_up().inverse(),
            eye: self.camera.eye(),
            orthographic: self.camera.projection == Projection::Orthographic,
        }
    }

    fn history_tab(&mut self, ui: &mut egui::Ui) {
        let done: Vec<String> = self.history.done_names().map(str::to_owned).collect();
        let undone: Vec<String> = self.history.undone_names().map(str::to_owned).collect();
        let why_not = self.why_no_edit();
        // Clicking an entry undoes or redoes up to and including it.
        let mut target: Option<isize> = None;
        let list = ui.add_enabled_ui(why_not.is_none(), |ui| {
            if ui.selectable_label(done.is_empty(), "Original").clicked() {
                target = Some(-(done.len() as isize));
            }
            for (i, name) in done.iter().enumerate() {
                let current = i + 1 == done.len();
                if ui.selectable_label(current, name).clicked() {
                    target = Some(i as isize + 1 - done.len() as isize);
                }
            }
            for (i, name) in undone.iter().enumerate() {
                let text = egui::RichText::new(name).weak();
                if ui.selectable_label(false, text).clicked() {
                    target = Some(i as isize + 1);
                }
            }
        });
        if let Some(why) = why_not {
            list.response.on_disabled_hover_text(why);
        }

        match target {
            Some(steps) if steps < 0 => (0..-steps).for_each(|_| self.undo_document()),
            Some(steps) => (0..steps).for_each(|_| self.redo_document()),
            None => {}
        }
    }

    /// Draws the plugin panel `title`, in the column or a window.
    pub(super) fn plugin_panel_tab(&mut self, ui: &mut egui::Ui, title: &str) {
        let camera = self.camera_focus();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (&self.document, self.target.frame) else {
            ui.label(egui::RichText::new("Open a file to edit.").weak());
            return;
        };
        let mut ctx = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        let Some((i, panel)) = self
            .registry
            .panels_mut()
            .iter_mut()
            .enumerate()
            .find(|(_, p)| p.title() == title)
        else {
            ui.label(egui::RichText::new("This panel's plugin is not loaded.").weak());
            return;
        };
        ctx.set_asker(Some(Asker::Panel(i)));
        panel.ui(ui, &mut ctx);
    }
}
