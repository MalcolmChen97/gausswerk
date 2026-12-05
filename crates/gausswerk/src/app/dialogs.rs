//! The open command and the open page.
//!
//! A command, a dialog panel ([`gw_plugin_api::Panel::is_dialog`]) set up
//! and run now and then, such as Decimate, shows in a panel at the
//! viewport's lower left, right of the rail, brought up from the rail, the
//! palette or the selection bar. One is open at a time: opening another
//! closes it. A page (`column.rs`) opens in the context area in the
//! sections' place instead, and floats as a window while the panels are
//! hidden.
//!
//! A command whose panel has an action ([`gw_plugin_api::Panel::action`])
//! goes the same way for every plugin. Set up: its result line and the
//! action's button. Running: its job's progress and Stop, which cancels the
//! job and changes nothing. Applied: the header reads the result, and once a
//! setting changes (the panel's [`gw_plugin_api::Panel::save_settings`]
//! differ from the run's, or it keeps none) Update replaces it: it undoes it
//! and runs again. Stopping an Update brings back the result it was
//! replacing. Once its result is no longer the history's last step (an
//! undo, another edit), or the layer that was active when it landed no
//! longer is, there's nothing left to adjust: it's set up again, with its
//! settings. It stays open until another command opens, or × or Esc. Running
//! again on top of a result is opening the command again. Its header folds
//! it to one line.
//!
//! The command opened last opens again with F4 ([`REPEAT`]), with the
//! settings it kept; it doesn't run. Escape stops the command's job, or
//! closes it, when the tool has nothing of its own to cancel.

use eframe::egui;
use gw_core::StepId;
use gw_plugin_api::{ActiveObject, Asker, DialogAction, EditorContext, Panel, icons};
use gw_plugin_kit::widgets;

use super::column::{self, Page};
use super::viewport_tab::{EDGE_MARGIN, show_pivoted};
use super::{GausswerkApp, panel_infos, shared};

/// Opens the command opened last again: F4, Office's Repeat. Free in every
/// tool: the tools' keys and the fly keys are letters. Not Alt+R, which
/// Radeon Software's overlay takes system-wide (`tool_keys`' tests list
/// the drivers' keys), nor Ctrl+R or Ctrl+Shift+R, the browsers' reload.
pub(super) const REPEAT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::F4);

/// How many of the commands opened last are kept.
const RECENT_LEN: usize = 5;

/// The command panel's width, in points.
const COMMAND_WIDTH: f32 = 300.0;

/// The open command and page.
#[derive(Default)]
pub struct Dialogs {
    /// The open command, by title.
    command: Option<String>,
    /// The page open in the context area.
    page: Option<Page>,
    /// The titles of the dialogs opened last, most recent first, kept
    /// between sessions; one whose plugin isn't loaded stays for when it's
    /// back.
    pub recent: Vec<String>,
    /// To bring the page's window to the front next frame (it was asked for
    /// while open).
    raise: bool,
    /// The open command's last run, until it closes.
    run: Option<Run>,
    /// Enter was pressed for the open command's action this frame.
    pub apply_key: bool,
    /// The command panel shows its header only, kept from one command to
    /// the next.
    folded: bool,
}

/// A command's run: what Update replaces.
struct Run {
    /// The step its result has in the history: the first one made after it
    /// ran (directly, or by the job it started).
    step: StepId,
    /// Its result is in the history (its step was seen last).
    landed: bool,
    /// The active layer once the result landed (which may have made a new
    /// layer active).
    layer: Option<usize>,
    /// Frames it has waited for its result with no job running: one that
    /// hasn't come two frames after the run made nothing.
    waited: u32,
    /// The command's settings when it ran ([`Panel::save_settings`]).
    settings: Option<String>,
    /// What it said running would make, when it ran: its result.
    outcome: String,
    /// The run an Update replaces, brought back if this one makes nothing.
    replaced: Option<Box<Run>>,
}

impl Dialogs {
    /// Whether the panel `title` is open, as the command or the page.
    pub fn is_open(&self, title: &str) -> bool {
        self.command.as_deref() == Some(title)
            || matches!(&self.page, Some(Page::Panel(open)) if open == title)
    }

    /// The open command's title, if any.
    pub fn command(&self) -> Option<&str> {
        self.command.as_deref()
    }

    /// The open page, if any.
    pub fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }

    /// Closes the open command, if any. True if there was one.
    pub fn close_command(&mut self) -> bool {
        self.run = None;
        self.command.take().is_some()
    }

    /// Closes the open page, if any. True if there was one.
    pub fn close_page(&mut self) -> bool {
        self.page.take().is_some()
    }

    /// Opens the command `title` afresh, noting it among the recent
    /// commands. It stays folded or not as the last one was left.
    fn open_command(&mut self, title: &str) {
        self.run = None;
        self.recent.retain(|r| r != title);
        self.recent.insert(0, title.to_owned());
        self.recent.truncate(RECENT_LEN);
        self.command = Some(title.to_owned());
    }

    fn open_page(&mut self, page: Page) {
        self.raise = true;
        self.page = Some(page);
    }

    /// Whether the open command's run has landed in the history.
    fn applied(&self) -> bool {
        self.run.as_ref().is_some_and(|run| run.landed)
    }
}

/// The layer a page's window is drawn in, to bring it to the front.
fn layer(id: egui::Id) -> egui::LayerId {
    egui::LayerId::new(egui::Order::Middle, id)
}

impl GausswerkApp {
    /// Shows the panel `title`: a section unfolds among the sections (and
    /// the page open in their place closes), made active with an object it
    /// applies to if the active one has no such section; a command opens
    /// afresh; a page opens (or comes to the front).
    pub(super) fn show_panel(&mut self, title: &str) {
        let panels = panel_infos(&mut self.registry);
        if column::is_section(&panels, title) {
            self.reveal_section = Some(title.to_owned());
            self.dialogs.close_page();
            self.activate_object_with(title);
        } else if column::is_dialog(&panels, title) {
            self.note_command(&panels, title);
            self.dialogs.open_command(title);
        } else {
            self.dialogs.open_page(Page::Panel(title.to_owned()));
        }
    }

    /// Makes active an object the section `title` applies to, unless the
    /// active one is: the active layer, else the Scene.
    fn activate_object_with(&mut self, title: &str) {
        let Some(doc) = &self.document else {
            return;
        };
        let panels = self.registry.panels_mut();
        let Some(applies) = panels
            .iter()
            .find(|p| p.title() == title)
            .map(|p| p.section().applies_to)
        else {
            return;
        };
        let active = shared::Shared::active_object(self.shared.active_object, doc);
        let layer = ActiveObject::Layer(doc.active_layer());
        if applies.object(active, doc) {
            return;
        }
        if applies.object(layer, doc) {
            self.set_active_object(layer);
        } else if applies.scene {
            self.set_active_object(ActiveObject::Scene);
        }
    }

    /// Opens `page`: a panel as [`Self::show_panel`] does, the history in
    /// the context area.
    pub(super) fn show_page(&mut self, page: Page) {
        match page {
            Page::Panel(title) => self.show_panel(&title),
            Page::History => self.dialogs.open_page(Page::History),
        }
    }

    /// The command opened last whose plugin is loaded, by title.
    pub(super) fn last_command(&mut self) -> Option<String> {
        let panels = panel_infos(&mut self.registry);
        let recent = &self.dialogs.recent;
        recent
            .iter()
            .find(|t| column::is_dialog(&panels, t))
            .cloned()
    }

    /// Opens the command opened last again, with the settings it kept.
    pub(super) fn repeat_command(&mut self) {
        if let Some(title) = self.last_command() {
            self.show_panel(&title);
        }
    }

    /// Escape for the open command or page: stops the command's job, or
    /// closes the command, or else the page. True if it did any.
    pub(super) fn escape_dialogs(&mut self) -> bool {
        if self.command_running() {
            self.stop_command();
            true
        } else {
            self.dialogs.close_command() || self.dialogs.close_page()
        }
    }

    /// Whether the open command's run is still making its result (its job
    /// is running).
    pub(super) fn command_running(&self) -> bool {
        let waiting = self.dialogs.run.as_ref().is_some_and(|run| !run.landed);
        waiting && self.jobs.running().is_some()
    }

    /// Cancels the running job, the open command's: its run then makes
    /// nothing, which [`Self::settle_run`] sees.
    fn stop_command(&mut self) {
        if let Some((_, handle)) = self.jobs.running() {
            handle.cancel();
        }
    }

    /// The main action of the panel `title`, if it's a command
    /// ([`Panel::action`]).
    pub(super) fn panel_action(&mut self, title: &str) -> Option<DialogAction> {
        self.with_panel(title, |panel, ctx| panel.action(ctx))
            .flatten()
    }

    /// The settings the panel `title` keeps ([`Panel::save_settings`]).
    fn panel_settings(&mut self, title: &str) -> Option<String> {
        self.registry
            .panels_mut()
            .iter()
            .find(|p| p.title() == title)
            .and_then(|p| p.save_settings())
    }

    /// Follows the open command's run: notes when its result lands; when it
    /// made nothing, goes back to setting up, or to the run an Update was
    /// replacing (whose result it brings back); once its result is no
    /// longer there to adjust, goes back to setting up.
    fn settle_run(&mut self) {
        let last = self.history.last_step();
        let active = self.document.as_ref().map(|doc| doc.active_layer());
        let job = self.jobs.running().is_some();
        let Some(run) = &mut self.dialogs.run else {
            return;
        };
        if run.landed {
            if last != Some(run.step) || run.layer != active {
                self.dialogs.run = None;
            }
            return;
        }
        if last == Some(run.step) {
            run.landed = true;
            run.layer = active;
        } else if !job {
            // A job its action asked for starts at the end of the frame.
            if run.waited < 2 {
                run.waited += 1;
            } else {
                let replaced = run.replaced.take();
                self.dialogs.run = replaced.map(|run| *run);
                if self.dialogs.run.is_some() {
                    self.redo_document();
                }
            }
        }
    }

    /// The open command's panel at the lower left of the viewport `rect`,
    /// right of the rail: its header, the plugin's settings (scrolling past
    /// a share of the viewport's height) and its footer
    /// ([`Self::command_footer`]). Returns where it is.
    pub(super) fn command_panel(&mut self, ctx: &egui::Context, rect: egui::Rect) -> egui::Rect {
        self.settle_run();
        let Some(title) = self.dialogs.command.clone() else {
            return egui::Rect::NOTHING;
        };
        let left = rect.left().max(self.viewport.rail_right) + EDGE_MARGIN;
        let frame = self
            .theme
            .float_frame(&ctx.global_style())
            .inner_margin(egui::Margin::same(10));
        let max_height = rect.height() * 0.6;
        let area = egui::Area::new(egui::Id::new("command panel"))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(left, rect.bottom() - EDGE_MARGIN))
            .constrain_to(rect);
        let mut close = false;
        let shown = show_pivoted(ctx, area, |ui| {
            // An area offers what it had last frame: room to grow into.
            ui.set_max_size(rect.size());
            frame.show(ui, |ui| {
                ui.set_width(COMMAND_WIDTH);
                close = self.command_header(ui, &title);
                if !self.dialogs.folded {
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("command", &title))
                        .max_height(max_height)
                        .show(ui, |ui| self.plugin_panel_tab(ui, &title));
                    self.command_footer(ui, &title);
                }
            });
        });
        // Enter is for the command drawn this frame.
        self.dialogs.apply_key = false;
        if close {
            if self.command_running() {
                self.stop_command();
            }
            self.dialogs.close_command();
            // What it drew over the viewport goes (`OverlayContext::is_open`).
            ctx.request_repaint();
        }
        shown.response.rect
    }

    /// The command panel's header: the command's icon and title, which fold
    /// and unfold it, the result once applied, and × to close it. True when
    /// × was clicked.
    fn command_header(&mut self, ui: &mut egui::Ui, title: &str) -> bool {
        let panels = panel_infos(&mut self.registry);
        let icon = Page::Panel(title.to_owned()).icon(&panels).to_owned();
        let result = self
            .dialogs
            .run
            .as_ref()
            .filter(|run| run.landed)
            .map(|run| run.outcome.clone());
        let mut close = false;
        ui.horizontal(|ui| {
            let mark = if result.is_some() {
                icons::CHECK
            } else {
                icon.as_str()
            };
            let text = egui::RichText::new(format!("{mark} {title}")).strong();
            let hover = if self.dialogs.folded {
                "Show its settings"
            } else {
                "Fold it to this line"
            };
            if ui
                .add(egui::Button::new(text).frame(false))
                .on_hover_text(hover)
                .clicked()
            {
                self.dialogs.folded ^= true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui
                    .add(egui::Button::new(icons::X).frame(false))
                    .on_hover_text("Close (Esc)")
                    .clicked();
                if let Some(result) = result.filter(|r| !r.is_empty()) {
                    ui.add(egui::Label::new(egui::RichText::new(result).weak()).truncate());
                }
            });
        });
        close
    }

    /// A command's bottom. Set up: its result line, and its action's button
    /// at the right. Running: the job's progress and Stop. Applied: nothing
    /// until a setting changes, then the result line and Update. Nothing for
    /// a dialog without an action, which draws its own buttons.
    fn command_footer(&mut self, ui: &mut egui::Ui, title: &str) {
        let Some(action) = self.panel_action(title) else {
            return;
        };
        let enter = std::mem::take(&mut self.dialogs.apply_key);
        if self.command_running() {
            ui.separator();
            // Enter does nothing here: pressed twice, it would stop the run.
            let mut stop = false;
            ui.horizontal(|ui| {
                if let Some((_, handle)) = self.jobs.running() {
                    ui.add(
                        egui::ProgressBar::new(handle.fraction())
                            .desired_width(COMMAND_WIDTH - 80.0)
                            .show_percentage()
                            .animate(true),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    stop |= ui
                        .button("Stop")
                        .on_hover_text("Cancel it, changing nothing (Esc)")
                        .clicked();
                });
            });
            if stop {
                self.stop_command();
            }
            return;
        }
        let applied = self.dialogs.applied();
        if applied {
            let now = self.panel_settings(title);
            let run = self.dialogs.run.as_ref();
            let changed = run.is_some_and(|run| run.settings.is_none() || run.settings != now);
            if !changed {
                return;
            }
        }
        let why_not = if self.can_edit() {
            action.why_not.clone()
        } else {
            Some("Wait for the running job to finish.".to_owned())
        };
        ui.separator();
        // What running (or updating) would make.
        if !action.outcome.is_empty() {
            ui.label(&action.outcome);
        }
        let (label, hint) = if applied {
            (
                "Update",
                "Replace the result with one made with these settings",
            )
        } else if action.label.is_empty() {
            ("Apply", action.hint.as_str())
        } else {
            (action.label.as_str(), action.hint.as_str())
        };
        let accent = ui.visuals().selection.bg_fill;
        let mut run = false;
        // In a row: a layout centered across takes all the height it's
        // offered, which in the panel is the viewport's.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Filled with the accent while it can run: the way forward.
                let mut button = egui::Button::new(label);
                if why_not.is_none() {
                    button = button.fill(accent);
                }
                let mut response = widgets::add_unless(ui, why_not.as_deref(), button);
                if !hint.is_empty() {
                    response = response.on_hover_text(hint);
                }
                run = response.clicked() || (enter && why_not.is_none());
            });
        });
        if let Some(why) = &why_not {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                ui.label(egui::RichText::new(why).weak().small());
            });
        }
        if run {
            let replaced = if applied {
                self.undo_document();
                self.dialogs.run.take().map(Box::new)
            } else {
                None
            };
            self.run_dialog(title, action.outcome, replaced);
        }
    }

    /// Runs the open command's action, noting the run: what it said it
    /// would make (`outcome`), and the run it replaces, if any.
    fn run_dialog(&mut self, title: &str, outcome: String, replaced: Option<Box<Run>>) {
        self.dialogs.run = Some(Run {
            step: self.history.next_step(),
            landed: false,
            layer: None,
            waited: 0,
            settings: self.panel_settings(title),
            outcome,
            replaced,
        });
        self.with_panel(title, |panel, ctx| panel.run_action(ctx));
    }

    /// Draws the open page as a window while the column is hidden.
    pub(super) fn dialogs_ui(&mut self, ctx: &egui::Context) {
        if self.column_shown() {
            return;
        }
        let Some(page) = self.dialogs.page.clone() else {
            return;
        };
        let title = page.title().to_owned();
        let id = egui::Id::new(("page", &title));
        if std::mem::take(&mut self.dialogs.raise) {
            ctx.move_to_top(layer(id));
        }
        let max_height = ctx.content_rect().height() * 0.7;
        let mut open = true;
        // Where it first appears (egui remembers where it was moved to): at
        // the viewport's right, clear of the view bar and the scene in the
        // middle. Pinned by its top, so it grows downwards when its content
        // changes, rather than moving what was just clicked.
        let pos = self.viewport.rect.right_top() + egui::vec2(-16.0, 160.0);
        egui::Window::new(title.as_str())
            .id(id)
            .open(&mut open)
            .collapsible(false)
            .default_width(300.0)
            .pivot(egui::Align2::RIGHT_TOP)
            .default_pos(pos)
            .resizable([true, false])
            .show(ctx, |ui| {
                // As tall as the page, but a tall one scrolls rather than
                // running off the screen. (The window's own scroll area never
                // shrinks to its content.)
                egui::ScrollArea::vertical()
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.page_body(ui, &page));
            });
        if !open {
            self.dialogs.close_page();
            // What it drew over the viewport goes (`OverlayContext::is_open`).
            ctx.request_repaint();
        }
    }

    /// Calls `f` with the panel titled `title` and a context for it, if a
    /// document is open and the panel's plugin is loaded.
    fn with_panel<R>(
        &mut self,
        title: &str,
        f: impl FnOnce(&mut dyn Panel, &mut EditorContext<'_>) -> R,
    ) -> Option<R> {
        let camera = self.camera_focus();
        let busy = self.busy();
        let (Some(doc), Some(target)) = (&self.document, self.target.frame) else {
            return None;
        };
        let mut ctx = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        let (i, panel) = self
            .registry
            .panels_mut()
            .iter_mut()
            .enumerate()
            .find(|(_, p)| p.title() == title)?;
        ctx.set_asker(Some(Asker::Panel(i)));
        Some(f(panel.as_mut(), &mut ctx))
    }
}
