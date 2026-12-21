//! Toasts: short notices at the viewport's bottom center for what
//! happened out of sight (a save finished, a job ended, a file didn't
//! open), and remarks in passing (what a plugin says, "Copied 3 splats").
//! They fade out by themselves, but errors, which say what to do, stay
//! until closed; the errors stay in Help → Messages after that too. The
//! last thing said, toast or not, stays as the status, which the viewport
//! shows while no file is open.

use eframe::egui;
/// The app's notices are the ones plugins give (`EditorContext::notify`).
pub(super) use gw_plugin_api::Notice;
use gw_plugin_api::icons;

use super::GausswerkApp;

/// How a notice looks. A trait, as `Notice` is the API crate's, which only
/// it can give methods of its own.
trait Look {
    /// Seconds shown, not counting while hovered; infinite: until closed.
    fn duration(self) -> f32;
    fn icon(self) -> &'static str;
    fn color(self, visuals: &egui::Visuals) -> egui::Color32;
}

impl Look for Notice {
    /// Errors stay until closed: they say what to do.
    fn duration(self) -> f32 {
        match self {
            Notice::Done | Notice::Info => 4.0,
            Notice::Error => f32::INFINITY,
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Notice::Done => icons::CHECK_CIRCLE,
            Notice::Info => icons::INFO,
            Notice::Error => icons::WARNING_CIRCLE,
        }
    }

    fn color(self, visuals: &egui::Visuals) -> egui::Color32 {
        match self {
            Notice::Done => egui::Color32::from_rgb(90, 180, 110),
            Notice::Info => visuals.selection.stroke.color,
            Notice::Error => visuals.error_fg_color,
        }
    }
}

struct Toast {
    notice: Notice,
    text: String,
    /// A remark in passing, which the next one replaces rather than
    /// stacking up ([`Toasts::remark`]).
    remark: bool,
    /// Its button, if it has one.
    offer: Option<Offer>,
    /// When it's gone (`egui::InputState::time`); set on its first frame.
    until: Option<f64>,
}

/// A toast's button.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Offer {
    /// Undo, for the edit that left the document at this revision: shown
    /// while nothing else has changed the document.
    Undo(u64),
    /// Adjust, which opens the panel of the command `id`, titled `title`:
    /// for a run that failed after its panel closed.
    Adjust { id: String, title: String },
}

/// What a click on a toast's button asks for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Clicked {
    Undo,
    /// Open the panel of the command with this id.
    Adjust(String),
}

/// At most this many are shown; a new one pushes out the oldest.
const MAX_TOASTS: usize = 4;
/// At most this many errors are kept for Help → Messages; the oldest go.
const MAX_MESSAGES: usize = 200;
/// Seconds a toast takes to fade out at the end.
const FADE: f32 = 0.4;
pub(super) const WIDTH: f32 = 320.0;

#[derive(Default)]
pub(super) struct Toasts {
    /// The last thing said (a notice, a remark, what a file holds), shown
    /// on the viewport while no file is open.
    pub(super) status: String,
    /// Oldest first.
    list: Vec<Toast>,
    /// The errors said, oldest first, for Help → Messages.
    messages: Vec<String>,
    /// The stack's size last frame.
    size: egui::Vec2,
}

impl Toasts {
    /// No toasts yet, with `status` as the last thing said.
    pub(super) fn new(status: String) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }

    pub(super) fn push(&mut self, notice: Notice, text: impl Into<String>) {
        let text = text.into();
        if notice == Notice::Error {
            self.messages.push(text.clone());
            if self.messages.len() > MAX_MESSAGES {
                self.messages.remove(0);
            }
        }
        // The same notice again (a save repeated) restarts the old one
        // rather than stacking copies.
        self.list.retain(|t| t.text != text);
        self.list.push(Toast {
            notice,
            remark: false,
            offer: None,
            until: None,
            text,
        });
        if self.list.len() > MAX_TOASTS {
            self.list.remove(0);
        }
    }

    /// Says `text` in passing: in the remark shown, if there is one, which
    /// then starts its time again, else in a new one. The same text again
    /// changes nothing, so a source may say it every frame.
    pub(super) fn remark(&mut self, text: impl Into<String>) {
        let text = text.into();
        match self.list.iter_mut().find(|t| t.remark) {
            Some(toast) if toast.text == text => {}
            Some(toast) => {
                toast.text = text;
                toast.until = None;
            }
            None => {
                self.push(Notice::Info, text);
                if let Some(toast) = self.list.last_mut() {
                    toast.remark = true;
                }
            }
        }
    }

    /// Takes away the toast showing `text`, if there is one.
    pub(super) fn dismiss(&mut self, text: &str) {
        self.list.retain(|t| t.text != text);
    }

    /// Gives the newest toast a button (`Offer`).
    pub(super) fn offer(&mut self, offer: Offer) {
        if let Some(toast) = self.list.last_mut() {
            toast.offer = Some(offer);
        }
    }

    /// The errors said, oldest first (Help → Messages).
    pub(super) fn messages(&self) -> &[String] {
        &self.messages
    }

    /// Forgets the errors said.
    pub(super) fn clear_messages(&mut self) {
        self.messages.clear();
    }

    /// The texts shown, oldest first. For tests.
    #[cfg(test)]
    pub(super) fn texts(&self) -> Vec<&str> {
        self.list.iter().map(|t| t.text.as_str()).collect()
    }

    /// Draws them stacked up from `anchor` (their bottom center) in `rect`,
    /// newest at the bottom, and counts their time down. `revision` is the
    /// document's now: a toast still offers to undo its edit if it's the
    /// one the document was left at. Returns the button clicked, if any.
    pub(super) fn ui(
        &mut self,
        ctx: &egui::Context,
        anchor: egui::Pos2,
        rect: egui::Rect,
        revision: Option<u64>,
    ) -> Option<Clicked> {
        if self.list.is_empty() {
            return None;
        }
        let now = ctx.input(|i| i.time);
        for toast in &mut self.list {
            toast
                .until
                .get_or_insert(now + f64::from(toast.notice.duration()));
        }
        let remaining = |toast: &Toast| toast.until.map_or(0.0, |until| (until - now) as f32);
        let mut closed = None;
        let mut clicked = None;
        let mut hovered = false;
        let shown = egui::Area::new(egui::Id::new("toasts"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(anchor)
            .constrain_to(rect)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_max_width(WIDTH);
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    for (i, toast) in self.list.iter().enumerate() {
                        ui.scope(|ui| {
                            ui.multiply_opacity((remaining(toast) / FADE).clamp(0.0, 1.0));
                            let mut frame = egui::Frame::popup(ui.style());
                            if toast.notice == Notice::Error {
                                // A red toast: something failed.
                                frame = frame.stroke(egui::Stroke::new(
                                    1.0,
                                    Notice::Error.color(ui.visuals()),
                                ));
                            }
                            let response = frame
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let color = toast.notice.color(ui.visuals());
                                        ui.label(
                                            egui::RichText::new(toast.notice.icon())
                                                .color(color)
                                                .size(16.0),
                                        );
                                        ui.add(egui::Label::new(&toast.text).wrap());
                                        if let Some(click) = offer_ui(ui, toast, revision) {
                                            clicked = Some(click);
                                            closed = Some(i);
                                        }
                                        if ui
                                            .small_button(icons::X)
                                            .on_hover_text("Dismiss")
                                            .clicked()
                                        {
                                            closed = Some(i);
                                        }
                                    });
                                })
                                .response;
                            hovered |= response.contains_pointer();
                        });
                    }
                });
            });
        // The area is placed by its corner using last frame's size, so a
        // toast more or less would hang off the viewport (or float above
        // it) for a frame: lay out again at once with the new size.
        let size = shown.response.rect.size();
        if size != self.size {
            self.size = size;
            ctx.request_discard("toasts resized");
        }
        if let Some(i) = closed {
            self.list.remove(i);
        }
        // Hovering any of them holds them all, to read them.
        if hovered {
            for toast in &mut self.list {
                toast.until = toast.until.map(|until| until.max(now + 1.0));
            }
        }
        self.list.retain(|t| remaining(t) > 0.0);
        // Wake up for the next fade, and every frame while one fades.
        if let Some(soonest) = self
            .list
            .iter()
            .map(remaining)
            .filter(|r| r.is_finite())
            .reduce(f32::min)
        {
            let wait = (soonest - FADE).max(0.0);
            ctx.request_repaint_after(std::time::Duration::from_secs_f32(wait));
        }
        clicked
    }
}

/// `toast`'s button, if it has one to show now (`revision`: the
/// document's), and whether it was clicked.
fn offer_ui(ui: &mut egui::Ui, toast: &Toast, revision: Option<u64>) -> Option<Clicked> {
    match &toast.offer {
        Some(Offer::Undo(made)) if Some(*made) == revision => {
            ui.button("Undo").clicked().then_some(Clicked::Undo)
        }
        Some(Offer::Adjust { id, title }) => ui
            .button("Adjust")
            .on_hover_text(format!("Open {title} to change its settings and try again"))
            .clicked()
            .then(|| Clicked::Adjust(id.clone())),
        _ => None,
    }
}

impl GausswerkApp {
    /// Help → Messages: the errors said, newest first, to read again
    /// after their toasts are closed.
    pub(super) fn messages_window(&mut self, ctx: &egui::Context) {
        let mut open = self.windows.messages;
        let mut clear = false;
        egui::Window::new("Messages")
            .open(&mut open)
            .collapsible(false)
            .default_width(380.0)
            .show(ctx, |ui| {
                let messages = self.toasts.messages();
                if messages.is_empty() {
                    ui.label(egui::RichText::new("No errors so far.").weak());
                    return;
                }
                egui::ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() * 0.6)
                    .show(ui, |ui| {
                        for message in messages.iter().rev() {
                            ui.horizontal(|ui| {
                                let color = Notice::Error.color(ui.visuals());
                                ui.label(egui::RichText::new(Notice::Error.icon()).color(color));
                                ui.add(egui::Label::new(message).wrap());
                            });
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .button("Copy messages")
                        .on_hover_text("For a bug report.")
                        .clicked()
                    {
                        ui.ctx().copy_text(messages.join("\n"));
                    }
                    clear = ui.button("Clear").clicked();
                });
            });
        if clear {
            self.toasts.clear_messages();
        }
        self.windows.messages = open;
    }
}
