//! The column at the viewport's right, which the app draws as one card in
//! two parts with a divider between them. On top, the outliner: the Layers
//! panel's tree of layers and mesh nodes, with the active object's header
//! under it ([`outliner`]). It's as tall as what it shows, between
//! [`OUTLINER_MIN`] and [`OUTLINER_MAX_SHARE`] of the column, until the
//! divider is dragged. Below, the context area, which holds the active
//! object's sections (`properties.rs`), or in their place a page: a panel
//! that's neither a section nor a command, or the history, opened from the
//! View menu (Edit for the history) or the palette under its title. Commands
//! open in their own panel over the viewport (`command_panel.rs`).
//!
//! There are no layouts to arrange: what the context area shows follows the
//! active object and what was opened. While the panels are hidden, the open
//! page floats as a window instead (`command_panel.rs`).

use eframe::egui;
use gw_plugin_api::{Asker, CameraFocus, PanelKind, Role, icons};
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
pub(super) enum Page {
    /// The undo history.
    History,
    /// A plugin panel, by id ([`gw_plugin_api::Registry::panel_id`]): a
    /// command or a page of its own.
    Panel(String),
}

impl Page {
    /// Its title, given the `panels` there are: a panel's id if its plugin
    /// isn't loaded.
    pub(super) fn title<'a>(&'a self, panels: &'a [PanelInfo]) -> &'a str {
        match self {
            Self::History => "History",
            Self::Panel(id) => panels
                .iter()
                .find(|p| p.id == *id)
                .map_or(id, |p| p.title.as_str()),
        }
    }

    /// Shown before its title in the palette.
    pub(super) fn icon<'a>(&self, panels: &'a [PanelInfo]) -> &'a str {
        match self {
            Self::History => icons::CLOCK_COUNTER_CLOCKWISE,
            Self::Panel(id) => panels
                .iter()
                .find(|p| p.id == *id)
                .map_or(icons::PUZZLE_PIECE, |p| p.icon.as_str()),
        }
    }
}

/// A plugin panel's id, title and what it is.
#[derive(Clone, Debug)]
pub(super) struct PanelInfo {
    /// [`gw_plugin_api::Registry::panel_id`].
    pub id: String,
    pub title: String,
    /// [`gw_plugin_api::PanelAbout::kind`].
    pub kind: PanelKind,
    /// [`gw_plugin_api::PanelAbout::order`].
    pub order: i32,
    /// [`gw_plugin_api::PanelAbout::icon`].
    pub icon: String,
}

impl PanelInfo {
    /// Its role, if it's a command, opened in the command panel.
    pub(super) fn command(&self) -> Option<Role> {
        match self.kind {
            PanelKind::Command(role) => Some(role),
            _ => None,
        }
    }

    /// Whether it's a section of the active object, shown in the context
    /// area.
    pub(super) fn is_section(&self) -> bool {
        matches!(self.kind, PanelKind::Section(_))
    }

    /// Neither a section nor a command: a page, or the outliner (an
    /// outliner after the first is shown as a page).
    pub(super) fn is_page(&self) -> bool {
        matches!(self.kind, PanelKind::Page | PanelKind::Outliner)
    }
}

/// Whether `id` is a panel that opens as a command.
pub(super) fn is_command(panels: &[PanelInfo], id: &str) -> bool {
    panels.iter().any(|p| p.id == id && p.command().is_some())
}

/// Whether `id` is a panel shown as a section.
pub(super) fn is_section(panels: &[PanelInfo], id: &str) -> bool {
    panels.iter().any(|p| p.id == id && p.is_section())
}

/// The panel at the column's top, by id: the first that says it's the
/// outliner (the Layers panel).
pub(super) fn outliner(panels: &[PanelInfo]) -> Option<&str> {
    panels
        .iter()
        .find(|p| p.kind == PanelKind::Outliner)
        .map(|p| p.id.as_str())
}

/// The panels, as indices into `panels`, by their place: their
/// [`gw_plugin_api::PanelAbout::order`], then their titles.
pub(super) fn panel_order(panels: &[PanelInfo]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..panels.len()).collect();
    order.sort_by(|&a, &b| {
        let key = |p: &PanelInfo| (p.order, p.title.clone());
        key(&panels[a]).cmp(&key(&panels[b]))
    });
    order
}

/// What can be opened as a page: the history, then the panels that are
/// neither sections, commands nor the outliner, in [`panel_order`].
pub(super) fn pages(panels: &[PanelInfo]) -> Vec<Page> {
    let outliner = outliner(panels);
    let mut pages = vec![Page::History];
    pages.extend(
        (panel_order(panels).into_iter())
            .map(|i| &panels[i])
            .filter(|p| p.is_page() && Some(p.id.as_str()) != outliner)
            .map(|p| Page::Panel(p.id.clone())),
    );
    pages
}

/// The column's own state; what the context area holds is
/// [`super::command_panel::CommandPanel`].
#[derive(Default)]
pub(super) struct Column {
    /// The outliner part's height as the divider was dragged to; `None`: it
    /// fits its content. Kept between sessions.
    pub dragged: Option<f32>,
    /// The outliner part's height that shows all of its content, as
    /// measured when it was last drawn.
    fits: f32,
    /// Where the divider was last drawn, for tests to drag it.
    #[cfg(test)]
    pub divider: Option<egui::Rect>,
}

impl GausswerkApp {
    /// Whether the column is shown: while the panels aren't hidden, and
    /// a scene or a page is open. With neither, it would only say to open a
    /// file, which the welcome screen says better with the room.
    pub(super) fn column_shown(&self) -> bool {
        !self.panels_hidden
            && (self.session.document().is_some() || self.command_panel.page().is_some())
    }

    /// The column: the outliner part, the divider, the context area.
    pub(super) fn column_ui(&mut self, ui: &mut egui::Ui) {
        let panels = panel_infos(&mut self.registry);
        let rect = ui.available_rect_before_wrap();
        // One card: the parts draw on its background, a line between them.
        let card = self.appearance.theme.card_frame(ui.style());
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
                // A vertical scroll area clips only top and bottom: across,
                // what's too wide for the column would draw on over the
                // viewport. Cut it at the card's edge.
                ui.set_clip_rect(ui.clip_rect().intersect(context));
                match self.command_panel.page().cloned() {
                    Some(page) => self.page_ui(ui, &page),
                    None => {
                        egui::ScrollArea::vertical()
                            .id_salt("sections")
                            .auto_shrink(false)
                            .show(ui, |ui| self.sections_ui(ui));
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
                self.plugin_panel_ui(ui, outliner);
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
        let response = response.on_hover_text("Drag to resize, double-click to fit the tree.");
        if response.double_clicked() {
            self.column.dragged = None;
        } else if response.dragged() {
            let dragged = self.column.dragged.unwrap_or(height) + response.drag_delta().y;
            self.column.dragged = Some(dragged.clamp(range.0, range.1));
        }
    }

    /// The open page in the context area, under its title and with × to
    /// close it.
    fn page_ui(&mut self, ui: &mut egui::Ui, page: &Page) {
        let title = page.title(&panel_infos(&mut self.registry)).to_owned();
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
        egui::ScrollArea::vertical()
            .id_salt(("page", &title))
            .auto_shrink(false)
            .show(ui, |ui| self.page_body(ui, page));
        if close {
            self.command_panel.close_page();
            // What it drew over the viewport goes (`OverlayContext::is_open`).
            ui.ctx().request_repaint();
        }
    }

    /// What `page` shows, in the context area or a window.
    pub(super) fn page_body(&mut self, ui: &mut egui::Ui, page: &Page) {
        match page {
            Page::History => {
                self.history_list(ui);
            }
            Page::Panel(id) => self.plugin_panel_ui(ui, id),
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
            fov_y: self.camera.fov_y,
        }
    }

    /// The undo history, oldest first: a click on a step undoes or redoes
    /// up to it. Whether one was clicked.
    pub(super) fn history_list(&mut self, ui: &mut egui::Ui) -> bool {
        let done: Vec<String> = self
            .session
            .history()
            .done_names()
            .map(str::to_owned)
            .collect();
        let undone: Vec<String> = self
            .session
            .history()
            .undone_names()
            .map(str::to_owned)
            .collect();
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
        target.is_some()
    }

    /// Draws the plugin panel `id`, in the column or a window.
    pub(super) fn plugin_panel_ui(&mut self, ui: &mut egui::Ui, id: &str) {
        let camera = self.camera_focus();
        let busy = self.busy();
        let Some(mut ctx) = self.session.context(busy, camera, &mut self.frame_actions) else {
            ui.label(egui::RichText::new("Open a file to edit.").weak());
            return;
        };
        let Some(i) = self.registry.panel_with_id(id) else {
            ui.label(egui::RichText::new("This panel's plugin is not loaded.").weak());
            return;
        };
        ctx.set_asker(Some(Asker::Panel(i)));
        self.registry.panels_mut()[i].ui(ui, &mut ctx);
    }
}
