//! Panels that open as floating dialogs ([`gw_plugin_api::Panel::is_dialog`]):
//! commands set up and run now and then, such as Decimate, brought up from
//! the Splats menu or the command palette instead of taking a dock tab. One
//! is open at a time: opening another closes it.
//!
//! A dialog whose panel has an action ([`gw_plugin_api::Panel::action`]) is
//! a command, which the app frames the same way for every plugin: its result
//! line, then Cancel and the action's button at its bottom. After a run it
//! stays open, reading "Applied", with Done in place of Cancel and Re-run
//! beside the action. Re-run replaces the result: it undoes it and runs again
//! with the settings as they are now. It's there while that result is still
//! the history's last step and the layer that was active when it landed is
//! still active; the action's own button runs anew, adding to what's there
//! (a second primitive, another round of decimation).
//!
//! The command opened last opens again with F4 ([`REPEAT`]), with the
//! settings it kept; it doesn't run. Escape closes the open one when the
//! tool has nothing of its own to cancel.

use eframe::egui;
use gw_core::StepId;
use gw_plugin_api::{Asker, EditorContext, Panel};
use gw_plugin_kit::widgets;

use super::dock::{self, Tab};
use super::orientation::{CUBE_AREA, CUBE_MARGIN};
use super::{GausswerkApp, panel_infos};

/// Opens the command opened last again: F4, Office's Repeat. Free in every
/// tool: the tools' keys and the fly keys are letters. Not Alt+R, which
/// Radeon Software's overlay takes system-wide (`tool_keys`' tests list
/// the drivers' keys), nor Ctrl+R or Ctrl+Shift+R, the browsers' reload.
pub(super) const REPEAT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::F4);

/// How many of the commands opened last are kept.
const RECENT_LEN: usize = 5;

/// The open dialog, by panel title.
#[derive(Default)]
pub struct Dialogs {
    open: Option<String>,
    /// The titles of the dialogs opened last, most recent first, kept
    /// between sessions; one whose plugin isn't loaded stays for when it's
    /// back.
    pub recent: Vec<String>,
    /// To bring to the front next frame (it was asked for while open).
    raise: bool,
    /// The open dialog's last run, until it closes.
    run: Option<Run>,
}

/// A command's run: what Re-run replaces.
struct Run {
    /// The step its result has in the history: the first one made after it
    /// ran (directly, or by the job it started).
    step: StepId,
    /// The active layer once the result landed (which may have made a new
    /// layer active); `None` until it has.
    layer: Option<usize>,
}

impl Dialogs {
    pub fn is_open(&self, title: &str) -> bool {
        self.open.as_deref() == Some(title)
    }

    pub fn close(&mut self, title: &str) {
        if self.is_open(title) {
            self.open = None;
            self.run = None;
        }
    }

    /// Closes the open dialog, if any. True if there was one.
    pub fn close_open(&mut self) -> bool {
        self.run = None;
        self.open.take().is_some()
    }

    fn open(&mut self, title: &str) {
        if !self.is_open(title) {
            self.open = Some(title.to_owned());
            self.run = None;
        }
        self.raise = true;
        self.recent.retain(|r| r != title);
        self.recent.insert(0, title.to_owned());
        self.recent.truncate(RECENT_LEN);
    }
}

/// The layer a dialog's window is drawn in, to bring it to the front.
fn layer(id: egui::Id) -> egui::LayerId {
    egui::LayerId::new(egui::Order::Middle, id)
}

impl GausswerkApp {
    /// Shows `tab`: a dialog panel opens (or comes to the front), a section
    /// of Properties shows that tab with the section unfolded, any other tab
    /// becomes the active one of its dock group.
    pub(super) fn show_tab(&mut self, tab: Tab) {
        let panels = panel_infos(&mut self.registry);
        match &tab {
            Tab::Panel(title) if dock::is_dialog(&panels, title) => self.dialogs.open(title),
            Tab::Panel(title) if dock::is_section(&panels, title) => {
                self.reveal_section = Some(title.clone());
                dock::show_tab(&mut self.dock, Tab::Properties, &panels);
            }
            _ => dock::show_tab(&mut self.dock, tab, &panels),
        }
    }

    /// The command opened last whose plugin is loaded, by title.
    pub(super) fn last_command(&mut self) -> Option<String> {
        let panels = panel_infos(&mut self.registry);
        let recent = &self.dialogs.recent;
        recent.iter().find(|t| dock::is_dialog(&panels, t)).cloned()
    }

    /// Opens the command opened last again, with the settings it kept.
    pub(super) fn repeat_command(&mut self) {
        if let Some(title) = self.last_command() {
            self.show_tab(Tab::Panel(title));
        }
    }

    /// Draws the open dialog: a window holding its panel and, for a command,
    /// its footer ([`Self::dialog_footer`]).
    pub(super) fn dialogs_ui(&mut self, ctx: &egui::Context) {
        let Some(title) = self.dialogs.open.clone() else {
            return;
        };
        let id = egui::Id::new(("dialog", &title));
        if std::mem::take(&mut self.dialogs.raise) {
            ctx.move_to_top(layer(id));
        }
        let max_height = ctx.content_rect().height() * 0.7;
        let mut open = true;
        let mut closed = false;
        // Where it first appears (egui remembers where it was moved to): at
        // the viewport's right, under the view cube and clear of the scene in
        // the middle. Pinned by its top, so it grows downwards when its
        // content changes, rather than moving what was just clicked.
        let below_cube = CUBE_AREA + 2.0 * CUBE_MARGIN;
        let pos = self.viewport.rect.right_top() + egui::vec2(-16.0, below_cube);
        egui::Window::new(title.as_str())
            .id(id)
            .open(&mut open)
            .collapsible(false)
            .default_width(300.0)
            .pivot(egui::Align2::RIGHT_TOP)
            .default_pos(pos)
            .resizable([true, false])
            .show(ctx, |ui| {
                // As tall as the panel, but a tall one scrolls rather than
                // running off the screen. (The window's own scroll area never
                // shrinks to its content.)
                egui::ScrollArea::vertical()
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.plugin_panel_tab(ui, &title));
                closed = self.dialog_footer(ui, &title);
            });
        if !open || closed {
            self.dialogs.close(&title);
            // What it drew over the viewport goes (`OverlayContext::is_open`).
            ctx.request_repaint();
        }
    }

    /// A command's bottom: its result line, then its action's button at the
    /// right with Cancel beside it; after a run, "Applied", with Done for
    /// Cancel and Re-run on the left. Nothing for a dialog without an action,
    /// which draws its own buttons. True when Cancel or Done was clicked.
    fn dialog_footer(&mut self, ui: &mut egui::Ui, title: &str) -> bool {
        let Some(action) = self
            .with_panel(title, |panel, ctx| panel.action(ctx))
            .flatten()
        else {
            return false;
        };
        // An action needs a document: `with_panel` gave none without.
        let Some(active) = self.document.as_ref().map(|d| d.active_layer()) else {
            return false;
        };
        let last = self.history.last_step();
        let applied = self.dialogs.run.as_mut().is_some_and(|run| {
            last == Some(run.step) && *run.layer.get_or_insert(active) == active
        });
        // Done once it ran, even if what it made has been undone or edited.
        let ran = self.dialogs.run.is_some();
        let why_not = if self.can_edit() {
            action.why_not.clone()
        } else {
            Some("Wait for the running job to finish.".to_owned())
        };
        ui.separator();
        if applied {
            ui.label(egui::RichText::new("Applied").weak());
        }
        // What running again would make, after a run as before.
        if !action.outcome.is_empty() {
            ui.label(&action.outcome);
        }
        let (mut run, mut rerun, mut close) = (false, false, false);
        let accent = ui.visuals().selection.bg_fill;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if action.label.is_empty() {
                "Apply"
            } else {
                action.label.as_str()
            };
            // Filled with the accent while it can run: the dialog's way
            // forward.
            let mut button = egui::Button::new(label);
            if why_not.is_none() {
                button = button.fill(accent);
            }
            let mut response = widgets::add_unless(ui, why_not.as_deref(), button);
            if !action.hint.is_empty() {
                response = response.on_hover_text(&action.hint);
            }
            run = response.clicked();
            close = ui.button(if ran { "Done" } else { "Cancel" }).clicked();
            if applied {
                rerun = widgets::add_unless(ui, why_not.as_deref(), egui::Button::new("Re-run"))
                    .on_hover_text(
                        "Replace the last result: undo it and run again with these settings",
                    )
                    .clicked();
            }
        });
        if rerun {
            self.undo_document();
            run = true;
        }
        if run {
            self.run_dialog(title);
        }
        close
    }

    /// Runs the open dialog's action, noting the run for Re-run.
    fn run_dialog(&mut self, title: &str) {
        self.dialogs.run = Some(Run {
            step: self.history.next_step(),
            layer: None,
        });
        self.with_panel(title, |panel, ctx| panel.run_action(ctx));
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
