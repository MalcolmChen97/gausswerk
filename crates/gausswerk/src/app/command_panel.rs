//! The open command and the open page.
//!
//! A command ([`gw_plugin_api::PanelKind::Command`]), set up and run now
//! and then, such as Decimate, shows in a panel at the
//! viewport's lower left, right of the rail, brought up from the rail, the
//! palette or the selection bar. One is open at a time: opening another
//! closes it. A page (`column.rs`) opens in the context area in the
//! sections' place instead, and floats as a window while the panels are
//! hidden.
//!
//! A command whose panel has an action ([`gw_plugin_api::Panel::action`])
//! goes the same way for every plugin, through the lifecycle in
//! `docs/ux-grammar.md` ("Commands"): set up, running (progress in the
//! header, `Cancel  Esc` in Close's place), applied (folded to its header,
//! which reads the result; Update replaces it once a setting changes, and
//! cancelling an Update brings it back), and set up again once its result is
//! no longer the history's last step or its layer no longer active.
//!
//! The command opened last opens again with F4 ([`REPEAT`]), with the
//! settings it kept; it doesn't run. Escape stops the command's job, or
//! closes it, when the tool has nothing of its own to cancel.

use eframe::egui;
use gw_core::StepId;
use gw_plugin_api::{ActiveObject, Asker, CommandAction, EditorContext, Panel, PanelKind, icons};

use super::column::{self, Page};
use super::viewport_area::{EDGE_MARGIN, show_pivoted};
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

/// The most of the viewport's height a command's settings take before
/// they scroll.
pub(super) const MAX_SHARE: f32 = 0.6;

/// A command open in the command panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Command {
    /// A command with a panel, by title.
    Panel(String),
    /// A command with handles: the tool at this index in the registry,
    /// while it's active ([`gw_plugin_api::Tool::action`]).
    Tool(usize),
}

/// The open command and page.
#[derive(Default)]
pub(super) struct CommandPanel {
    /// The open command.
    command: Option<Command>,
    /// The tool active before a command with handles was picked, which
    /// comes back when it's left.
    pub(super) tool_before: Option<usize>,
    /// The page open in the context area.
    page: Option<Page>,
    /// The titles of the commands opened last, most recent first, kept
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
    /// The command panel shows its header only: once a run has landed, or
    /// when its header was clicked.
    pub(super) folded: bool,
    /// Why the open command's last run failed, shown above its buttons,
    /// whose main one then reads Try again.
    pub(super) failed: Option<String>,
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
    /// Its result, for the header: what it said running would make, until
    /// its job or the plugin says what it made ([`CommandPanel::claim_result`]).
    outcome: String,
    /// What it said running would make, which Update would make again: the
    /// command's action, asked now, describes the document with the result
    /// in it, not the one Update runs on.
    asked: String,
    /// The run an Update replaces, brought back if this one makes nothing.
    replaced: Option<Box<Run>>,
}

impl CommandPanel {
    /// Whether the panel `title` is open, as the command or the page.
    pub(super) fn is_open(&self, title: &str) -> bool {
        self.command() == Some(title)
            || matches!(&self.page, Some(Page::Panel(open)) if open == title)
    }

    /// The open command's title, if one with a panel is open.
    pub(super) fn command(&self) -> Option<&str> {
        match &self.command {
            Some(Command::Panel(title)) => Some(title),
            _ => None,
        }
    }

    /// The open command with handles: its tool's index.
    pub(super) fn tool_command(&self) -> Option<usize> {
        match self.command {
            Some(Command::Tool(i)) => Some(i),
            _ => None,
        }
    }

    /// Moves the tools it keeps by index to where they are once a plugin is
    /// taken out ([`gw_plugin_api::Unregistered`]): a command with handles
    /// whose tool was the plugin's closes.
    #[cfg(feature = "wasm-plugins")]
    pub(super) fn forget(&mut self, gone: &gw_plugin_api::Unregistered) {
        self.tool_before = self.tool_before.and_then(|i| gone.tool(i));
        if let Some(Command::Tool(i)) = self.command {
            match gone.tool(i) {
                Some(now) => self.command = Some(Command::Tool(now)),
                None => {
                    self.close_command();
                }
            }
        }
    }

    /// Whether a command is open, one with a panel or with handles.
    pub(super) fn has_command(&self) -> bool {
        self.command.is_some()
    }

    /// The open page, if any.
    pub(super) fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }

    /// Closes the open command, if any. True if there was one.
    pub(super) fn close_command(&mut self) -> bool {
        self.run = None;
        self.failed = None;
        self.command.take().is_some()
    }

    /// Closes the open page, if any. True if there was one.
    pub(super) fn close_page(&mut self) -> bool {
        self.page.take().is_some()
    }

    /// Opens the command `title` afresh, unfolded, noting it among the
    /// recent commands.
    fn open_command(&mut self, title: &str) {
        self.run = None;
        self.failed = None;
        self.folded = false;
        self.recent.retain(|r| r != title);
        self.recent.insert(0, title.to_owned());
        self.recent.truncate(RECENT_LEN);
        self.command = Some(Command::Panel(title.to_owned()));
    }

    /// Opens the command with handles of the tool at `i`, in place of the
    /// open command.
    pub(super) fn open_tool(&mut self, i: usize) {
        self.run = None;
        self.failed = None;
        self.folded = false;
        self.command = Some(Command::Tool(i));
    }

    fn open_page(&mut self, page: Page) {
        self.raise = true;
        self.page = Some(page);
    }

    /// Takes `message`, what the open command's run said it made (its
    /// job's message, a remark), as its result for the header, if a run is
    /// waiting for its result. True if it took it: no toast says it then.
    pub(super) fn claim_result(&mut self, message: &str) -> bool {
        match &mut self.run {
            Some(run) if !run.landed && self.command.is_some() => {
                message.clone_into(&mut run.outcome);
                true
            }
            _ => false,
        }
    }

    /// The open command's result once its run has landed, for the header.
    pub(super) fn result(&self) -> Option<&str> {
        self.run
            .as_ref()
            .filter(|run| run.landed)
            .map(|run| run.outcome.as_str())
    }

    /// Whether the open command has a run, landed or not.
    pub(super) fn has_run(&self) -> bool {
        self.run.is_some()
    }

    /// Whether the open command's run has landed in the history.
    pub(super) fn applied(&self) -> bool {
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
            self.open_sections.reveal = Some(title.to_owned());
            self.command_panel.close_page();
            self.activate_object_with(title);
        } else if column::is_command(&panels, title) {
            // One command at a time: a command with handles is left (keeping
            // its work), its tool going back to the one before.
            if self.command_panel.tool_command().is_some() {
                self.leave_tool_command(false);
            }
            self.command_panel.open_command(title);
        } else {
            self.command_panel.open_page(Page::Panel(title.to_owned()));
        }
    }

    /// Makes active an object the section `title` applies to, unless the
    /// active one is: the active layer, else the Scene.
    fn activate_object_with(&mut self, title: &str) {
        let Some(doc) = self.session.document() else {
            return;
        };
        let panels = self.registry.panels_mut();
        let Some(applies) = panels
            .iter()
            .find(|p| p.about().name == title)
            .and_then(|p| match p.about().kind {
                PanelKind::Section(section) => Some(section.applies_to),
                _ => None,
            })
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
        } else if applies.object(ActiveObject::Scene, doc) {
            self.set_active_object(ActiveObject::Scene);
        }
    }

    /// Opens `page`: a panel as [`Self::show_panel`] does, the history in
    /// the context area.
    pub(super) fn show_page(&mut self, page: Page) {
        match page {
            Page::Panel(title) => self.show_panel(&title),
            Page::History => self.command_panel.open_page(Page::History),
        }
    }

    /// The command opened last whose plugin is loaded, by title.
    pub(super) fn last_command(&mut self) -> Option<String> {
        let panels = panel_infos(&mut self.registry);
        let recent = &self.command_panel.recent;
        recent
            .iter()
            .find(|t| column::is_command(&panels, t))
            .cloned()
    }

    /// Opens the command opened last again, with the settings it kept.
    pub(super) fn repeat_command(&mut self) {
        if let Some(title) = self.last_command() {
            self.show_panel(&title);
        }
    }

    /// Escape for the open command or page: cancels the command's job, or
    /// leaves the command (a command with handles dropping what it has
    /// placed), or else closes the page. True if it did any.
    pub(super) fn escape_command_or_page(&mut self) -> bool {
        if self.command_running() {
            self.stop_command();
            true
        } else if self.command_panel.tool_command().is_some() {
            // As its Cancel.
            self.leave_tool_command(true);
            true
        } else {
            self.command_panel.close_command() || self.command_panel.close_page()
        }
    }

    /// Whether the open command's run is still making its result (its job
    /// is running).
    pub(super) fn command_running(&self) -> bool {
        let waiting = self
            .command_panel
            .run
            .as_ref()
            .is_some_and(|run| !run.landed);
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
    pub(super) fn panel_action(&mut self, title: &str) -> Option<CommandAction> {
        self.with_panel(title, |panel, ctx| panel.action(ctx))
            .flatten()
    }

    /// The settings the panel `title` keeps ([`Panel::save_settings`]).
    fn panel_settings(&mut self, title: &str) -> Option<String> {
        self.registry
            .panels_mut()
            .iter()
            .find(|p| p.about().name == title)
            .and_then(|p| p.save_settings())
    }

    /// Follows the open command's run: notes when its result lands; when it
    /// made nothing, goes back to setting up, or to the run an Update was
    /// replacing (whose result it brings back); once its result is no
    /// longer there to adjust, goes back to setting up.
    fn settle_run(&mut self) {
        let last = self.session.history().last_step();
        let active = self.session.document().map(|doc| doc.active_layer());
        let job = self.jobs.running().is_some();
        let Some(run) = &mut self.command_panel.run else {
            return;
        };
        if run.landed {
            if last != Some(run.step) || run.layer != active {
                // Set up again, its settings showing.
                self.command_panel.run = None;
                self.command_panel.folded = false;
            }
            return;
        }
        if last == Some(run.step) {
            run.landed = true;
            run.layer = active;
            // Its header reads the result; the settings are a click away.
            self.command_panel.folded = true;
        } else if !job {
            // A job its action asked for starts at the end of the frame.
            if run.waited < 2 {
                run.waited += 1;
            } else {
                let replaced = run.replaced.take();
                self.command_panel.run = replaced.map(|run| *run);
                if self.command_panel.run.is_some() {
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
        self.sync_tool_command();
        self.settle_run();
        let shown = match self.command_panel.command.clone() {
            None => return egui::Rect::NOTHING,
            Some(Command::Panel(title)) => {
                let (mut close, mut left) = (false, false);
                let shown = self.command_area(ctx, rect, |app, ui| {
                    let panels = panel_infos(&mut app.registry);
                    let icon = Page::Panel(title.clone()).icon(&panels).to_owned();
                    left = app.command_header(ui, &icon, &title);
                    let id = egui::Id::new(("command body", &title));
                    let open = !app.command_panel.folded;
                    super::folding::fold_body(ui, id, open, |ui| {
                        ui.add_space(4.0);
                        // Its settings can't change the run going on: only
                        // Cancel is left to press.
                        let running = app.command_running();
                        egui::ScrollArea::vertical()
                            .id_salt(("command", &title))
                            .max_height(rect.height() * MAX_SHARE)
                            .show(ui, |ui| {
                                ui.add_enabled_ui(!running, |ui| app.plugin_panel_ui(ui, &title))
                            });
                        close = app.command_footer(ui, &title);
                    });
                });
                if left {
                    // As Escape.
                    self.escape_command_or_page();
                    ctx.request_repaint();
                } else if close {
                    self.command_panel.close_command();
                    // What it drew over the viewport goes (`OverlayContext::is_open`).
                    ctx.request_repaint();
                }
                shown
            }
            Some(Command::Tool(i)) => self.tool_command_panel(ctx, rect, i),
        };
        // Enter is for the command drawn this frame.
        self.command_panel.apply_key = false;
        shown
    }

    /// The command panel's card at the lower left of the viewport `rect`,
    /// right of the rail, holding what `add` draws. Returns where it is.
    pub(super) fn command_area(
        &mut self,
        ctx: &egui::Context,
        rect: egui::Rect,
        add: impl FnOnce(&mut Self, &mut egui::Ui),
    ) -> egui::Rect {
        let left = rect.left().max(self.viewport.rail_right) + EDGE_MARGIN;
        let frame = self
            .theme
            .float_frame(&ctx.global_style())
            .inner_margin(egui::Margin::same(10));
        let area = egui::Area::new(egui::Id::new("command panel"))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(left, rect.bottom() - EDGE_MARGIN))
            .constrain_to(rect);
        let shown = show_pivoted(ctx, area, |ui| {
            // An area offers what it had last frame: room to grow into.
            ui.set_max_size(rect.size());
            frame.show(ui, |ui| {
                ui.set_width(COMMAND_WIDTH);
                add(self, ui);
            });
        });
        shown.response.rect
    }

    /// The command panel's header: the command's icon and title (once
    /// applied, a check mark and the result), while its job runs the job's
    /// progress, and at the right end the fold arrow; folded, the footer's
    /// `Close  Esc` (`Cancel` while there's something to drop) before it, so Escape's meaning stays in
    /// sight. A click anywhere else on it folds or unfolds the panel. One
    /// button for assistive technology and tests, named by the mark and
    /// title. True when its Cancel was clicked.
    pub(super) fn command_header(&mut self, ui: &mut egui::Ui, icon: &str, title: &str) -> bool {
        let leave = self.command_leave();
        let mut left = false;
        let result = self.command_panel.result().map(str::to_owned);
        // The one place the command's job shows (the panel's Cancel cancels
        // it): where it was started, rather than the top bar.
        let progress = self
            .command_running()
            .then(|| self.jobs.running().map(|(_, handle)| handle.fraction()))
            .flatten();
        let folded = self.command_panel.folded;
        let mark = if result.is_some() { icons::CHECK } else { icon };
        let name = format!("{mark} {title}");
        let height = ui.spacing().interact_size.y + 4.0;
        let (rect, row) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::click(),
        );
        row.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
        let visuals = ui.visuals().clone();
        let text = if row.hovered() {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                // Text the header's click goes through.
                ui.style_mut().interaction.selectable_labels = false;
                let arrow = if folded {
                    icons::CARET_RIGHT
                } else {
                    icons::CARET_DOWN
                };
                ui.label(egui::RichText::new(arrow).color(visuals.weak_text_color()));
                if folded {
                    // Added after the row, so it takes its own clicks.
                    left = ui
                        .add(egui::Button::new(leave.0).shortcut_text("Esc"))
                        .on_hover_text(leave.1)
                        .clicked();
                }
                if let Some(fraction) = progress {
                    ui.label(
                        egui::RichText::new(format!("{:.0}%", fraction * 100.0))
                            .weak()
                            .monospace(),
                    );
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .desired_width(if folded { 50.0 } else { 90.0 })
                            .desired_height(6.0)
                            .fill(visuals.selection.bg_fill)
                            .animate(true),
                    );
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    // Painted, not a label: the header is the one node named
                    // so. Strong, as headings are: drawn twice, a hair apart.
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let galley = ui.painter().layout_no_wrap(name.clone(), font, text);
                    let (at, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
                    ui.painter().galley(at.min, galley.clone(), text);
                    ui.painter()
                        .galley(at.min + egui::vec2(0.4, 0.0), galley, text);
                    if let Some(result) = result.filter(|r| !r.is_empty()) {
                        ui.add(egui::Label::new(egui::RichText::new(result).weak()).truncate());
                    }
                });
            },
        );
        let hover = if folded {
            "Show its settings"
        } else {
            "Fold it to this line"
        };
        if row.on_hover_text(hover).clicked() {
            self.command_panel.folded ^= true;
        }
        left
    }

    /// The open command's way out, Escape's: its label and tooltip.
    /// Cancel only when leaving drops something (the running job's result,
    /// a command with handles' placed handles); otherwise Close, as a
    /// command set up but not run, or whose run was cancelled, has nothing
    /// to drop: its settings stay for next time.
    pub(super) fn command_leave(&mut self) -> (&'static str, &'static str) {
        let running = self.command_running();
        match self.command_panel.command {
            Some(Command::Tool(_)) => (
                "Cancel",
                "Drop what's placed and go back to the tool before",
            ),
            _ if running => ("Cancel", "Cancel the run, changing nothing"),
            _ if self.command_panel.applied() => ("Close", "Close it, keeping what it made"),
            _ => ("Close", "Close it: nothing has been changed"),
        }
    }

    /// A command's bottom: the result line, then `Close  Esc` and its
    /// action's button with `Enter`, the reason it can't run under them.
    /// Running: the action's button disabled, Cancel cancelling the job
    /// (which shows in the header). Applied: Close again, and once a
    /// setting changes the result line and Update. A command without an
    /// action draws its own buttons: it has Close alone. True when it's to
    /// close.
    fn command_footer(&mut self, ui: &mut egui::Ui, title: &str) -> bool {
        let action = self.panel_action(title);
        let enter = std::mem::take(&mut self.command_panel.apply_key);
        let running = self.command_running();
        let applied = self.command_panel.applied();
        let changed = applied && {
            let now = self.panel_settings(title);
            let run = self.command_panel.run.as_ref();
            run.is_some_and(|run| run.settings.is_none() || run.settings != now)
        };
        // The main button, unless there's none to show: (label, hint).
        let main = action.as_ref().filter(|_| !applied || changed).map(|a| {
            if applied {
                (
                    "Update".to_owned(),
                    "Replace the result with one made with these settings".to_owned(),
                )
            } else if self.command_panel.failed.is_some() {
                (
                    "Try again".to_owned(),
                    "Run it again, with these settings".to_owned(),
                )
            } else if a.label.is_empty() {
                ("Apply".to_owned(), a.hint.clone())
            } else {
                (a.label.clone(), a.hint.clone())
            }
        });
        // Why the main button can't be pressed; none while it runs, which
        // the header shows. Update runs on the document without the result
        // (which may hide what the command ran on, or make another layer
        // active), so what the action says about the document now doesn't
        // count: it's asked again once the result is undone.
        let why_not = match &action {
            _ if running => None,
            Some(_) if !self.can_edit() => Some("Wait for the running job to finish.".to_owned()),
            Some(_) if applied => None,
            Some(a) => a.why_not.clone(),
            None => None,
        };
        ui.separator();
        if let Some(failed) = &self.command_panel.failed {
            ui.add(
                egui::Label::new(egui::RichText::new(failed).color(ui.visuals().error_fg_color))
                    .wrap(),
            );
        }
        let outcome = match (&action, &self.command_panel.run) {
            (Some(_), Some(run)) if applied => run.asked.as_str(),
            (Some(a), _) => a.outcome.as_str(),
            (None, _) => "",
        };
        if main.is_some() && !outcome.is_empty() {
            // What running (or updating) would make.
            ui.label(outcome);
        }
        let leave = self.command_leave();
        let main = main.as_ref().map(|(label, hint)| Main {
            label,
            hint,
            can: why_not.is_none() && !running,
            why_not: why_not.as_deref(),
        });
        let (cancel, run) = footer_buttons(ui, leave, main.as_ref(), enter);
        if cancel && running {
            self.stop_command();
            return false;
        }
        if run && let Some(a) = action {
            if applied {
                self.update_command(title);
            } else {
                self.run_command(title, a.outcome, None);
            }
        }
        cancel
    }

    /// Replaces the open command's result: undoes it and runs the action
    /// again, on the document as it was before. If the action can't run
    /// there (its settings now say why not), the result comes back and the
    /// reason shows.
    fn update_command(&mut self, title: &str) {
        self.undo_document();
        // What the action and the run see is this frame's target, from
        // before the undo.
        self.target.frame = self.transform_target();
        let replaced = self.command_panel.run.take().map(Box::new);
        match self.panel_action(title) {
            Some(a) if a.why_not.is_none() => self.run_command(title, a.outcome, replaced),
            a => {
                self.redo_document();
                self.target.frame = self.transform_target();
                self.command_panel.run = replaced.map(|run| *run);
                self.command_panel.failed = a.and_then(|a| a.why_not);
            }
        }
    }

    /// Runs the open command's action, noting the run: what it said it
    /// would make (`outcome`), and the run it replaces, if any.
    fn run_command(&mut self, title: &str, outcome: String, replaced: Option<Box<Run>>) {
        self.command_panel.failed = None;
        self.command_panel.run = Some(Run {
            step: self.session.history().next_step(),
            landed: false,
            layer: None,
            waited: 0,
            settings: self.panel_settings(title),
            asked: outcome.clone(),
            outcome,
            replaced,
        });
        self.with_panel(title, |panel, ctx| panel.run_action(ctx));
    }

    /// Draws the open page as a window while the column is hidden.
    pub(super) fn page_window_ui(&mut self, ctx: &egui::Context) {
        if self.column_shown() {
            return;
        }
        let Some(page) = self.command_panel.page.clone() else {
            return;
        };
        let title = page.title().to_owned();
        let id = egui::Id::new(("page", &title));
        if std::mem::take(&mut self.command_panel.raise) {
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
            self.command_panel.close_page();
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
        let (Some(doc), Some(target)) = (self.session.document(), self.target.frame) else {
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
            .find(|(_, p)| p.about().name == title)?;
        ctx.set_asker(Some(Asker::Panel(i)));
        Some(f(panel.as_mut(), &mut ctx))
    }
}

/// A command panel's main button.
pub(super) struct Main<'a> {
    /// Named by its verb ("Decimate").
    pub label: &'a str,
    /// Its tooltip, if any.
    pub hint: &'a str,
    /// It can be pressed now.
    pub can: bool,
    /// Why it can't, shown under the buttons.
    pub why_not: Option<&'a str>,
}

/// A command panel's buttons, at its bottom right: `leave` (its label and
/// tooltip: Cancel or Close) with `Esc`, and the main one, if any, with
/// `Enter`, filled with the accent while it can be pressed; why it can't
/// under them. `enter`: Enter was pressed for it. Returns whether `leave`
/// was clicked, and whether the main button was pressed.
pub(super) fn footer_buttons(
    ui: &mut egui::Ui,
    leave: (&str, &str),
    main: Option<&Main<'_>>,
    enter: bool,
) -> (bool, bool) {
    let accent = ui.visuals().selection.bg_fill;
    let (mut left, mut run) = (false, false);
    // In a row: a layout centered across takes all the height it's offered,
    // which in the panel is the viewport's.
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(main) = main {
                // Filled with the accent while it can run: the way forward.
                let mut button = egui::Button::new(main.label).shortcut_text("Enter");
                if main.can {
                    button = button.fill(accent);
                }
                let mut response = ui.add_enabled(main.can, button);
                if !main.hint.is_empty() {
                    response = response.on_hover_text(main.hint);
                }
                run = response.clicked() || (enter && main.can);
            }
            left = ui
                .add(egui::Button::new(leave.0).shortcut_text("Esc"))
                .on_hover_text(leave.1)
                .clicked();
        });
    });
    if let Some(why) = main.and_then(|m| m.why_not) {
        // Wrapped, aligned right: in a row laid out right to left a long
        // reason would grow out of the panel's left edge, over the rail.
        ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(why).weak().small()).wrap());
        });
    }
    (left, run)
}
