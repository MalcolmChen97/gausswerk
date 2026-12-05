//! Toasts: short notices at the viewport's bottom-right corner for what
//! happened out of sight (a save finished, a job ended, a file didn't
//! open), and remarks in passing (what a plugin says, "Copied 3 splats").
//! They fade out by themselves.

use eframe::egui;
use gw_plugin_api::icons;

/// The app's notices are the ones plugins give (`EditorContext::notify`).
pub use gw_plugin_api::Notice;

/// How a notice looks. A trait, as `Notice` is the API crate's, which only
/// it can give methods of its own.
trait Look {
    /// Seconds shown, not counting while hovered.
    fn duration(self) -> f32;
    fn icon(self) -> &'static str;
    fn color(self, visuals: &egui::Visuals) -> egui::Color32;
}

impl Look for Notice {
    /// Errors stay longer: they usually say what to do.
    fn duration(self) -> f32 {
        match self {
            Notice::Done | Notice::Info => 4.0,
            Notice::Error => 10.0,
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
    /// The document's revision right after the edit it reports, which it
    /// offers to undo while nothing else has changed the document.
    undo: Option<u64>,
    /// When it's gone (`egui::InputState::time`); set on its first frame.
    until: Option<f64>,
}

/// At most this many are shown; a new one pushes out the oldest.
const MAX_TOASTS: usize = 4;
/// Seconds a toast takes to fade out at the end.
const FADE: f32 = 0.4;
const MARGIN: f32 = 12.0;
const WIDTH: f32 = 320.0;

#[derive(Default)]
pub struct Toasts {
    /// Oldest first.
    list: Vec<Toast>,
    /// The stack's size last frame.
    size: egui::Vec2,
}

impl Toasts {
    pub fn push(&mut self, notice: Notice, text: impl Into<String>) {
        let text = text.into();
        // The same notice again (a save repeated) restarts the old one
        // rather than stacking copies.
        self.list.retain(|t| t.text != text);
        self.list.push(Toast {
            notice,
            remark: false,
            undo: None,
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
    pub fn remark(&mut self, text: impl Into<String>) {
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
    pub fn dismiss(&mut self, text: &str) {
        self.list.retain(|t| t.text != text);
    }

    /// Gives the newest toast an Undo button, for the edit that left the
    /// document at `revision`.
    pub fn offer_undo(&mut self, revision: u64) {
        if let Some(toast) = self.list.last_mut() {
            toast.undo = Some(revision);
        }
    }

    /// The texts shown, oldest first. For tests.
    #[cfg(test)]
    pub fn texts(&self) -> Vec<&str> {
        self.list.iter().map(|t| t.text.as_str()).collect()
    }

    /// Draws them stacked up from the bottom-right corner of `rect` (above
    /// the viewport's instruction line and selection bar), newest
    /// at the bottom, and counts their time down. `revision` is the
    /// document's now: a toast still offers to undo its edit if it's the
    /// one the document was left at. Returns whether Undo was clicked.
    pub fn ui(&mut self, ctx: &egui::Context, rect: egui::Rect, revision: Option<u64>) -> bool {
        if self.list.is_empty() {
            return false;
        }
        let now = ctx.input(|i| i.time);
        for toast in &mut self.list {
            toast
                .until
                .get_or_insert(now + f64::from(toast.notice.duration()));
        }
        let remaining = |toast: &Toast| toast.until.map_or(0.0, |until| (until - now) as f32);
        let mut closed = None;
        let mut undo = false;
        let mut hovered = false;
        let shown = egui::Area::new(egui::Id::new("toasts"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(rect.right_bottom() - egui::vec2(MARGIN, MARGIN))
            .constrain_to(rect)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_max_width(WIDTH);
                // Right-aligned, to line up with the corner.
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    for (i, toast) in self.list.iter().enumerate() {
                        ui.scope(|ui| {
                            ui.multiply_opacity((remaining(toast) / FADE).clamp(0.0, 1.0));
                            let response = egui::Frame::popup(ui.style())
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let color = toast.notice.color(ui.visuals());
                                        ui.label(
                                            egui::RichText::new(toast.notice.icon())
                                                .color(color)
                                                .size(16.0),
                                        );
                                        ui.add(egui::Label::new(&toast.text).wrap());
                                        if toast.undo.is_some()
                                            && toast.undo == revision
                                            && ui.button("Undo").clicked()
                                        {
                                            undo = true;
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
        if let Some(soonest) = self.list.iter().map(remaining).reduce(f32::min) {
            let wait = (soonest - FADE).max(0.0);
            ctx.request_repaint_after(std::time::Duration::from_secs_f32(wait));
        }
        undo
    }
}
