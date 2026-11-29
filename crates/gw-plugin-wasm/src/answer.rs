//! Answers from a plugin, done after the call that asked for them.
//!
//! No call into a plugin is waited for: each is made on the plugin's
//! thread (see `calls.rs`), which sends its answer to a channel and wakes
//! the UI, and what asked checks the channel each frame. See
//! `docs/design/sandboxed-plugins.md`, "Calls off the UI thread".
//!
//! - A menu item's or a panel's event's answer (what it returned, and the
//!   edits and job it asked for while it ran) goes to the plugin's frame
//!   hook ([`WasmFrameHook`]), which makes its edits, as it does a tool's
//!   hits'.
//! - A view, an overlay, a tool's options and the plugin's settings are
//!   asked for again when what they show may have changed ([`Asking`]),
//!   and the last answer is used meanwhile.
//! - A tool takes its own answers while it's active (it alone can draw
//!   its marks, start its stroke), and leaves those still to come to the
//!   frame hook when it's deactivated, which makes their edits only.
//!
//! The user may edit while a plugin works, so an answer may come for an
//! older revision of the document. Its edits are made against the document
//! as it is then, as those of answers made in one frame always were, with
//! the revision the call saw as their base: one an undo since made stale is
//! refused (`History::apply`). One made on another document (a file opened
//! since) is dropped.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;

use crate::engine::Store;
use gw_plugin_api::gw_core::{Base, Document, Named};
use gw_plugin_api::{EditorContext, FrameHook, Request, RequestId, egui};

use crate::bindings::gausswerk::plugin::types::Action;
use crate::host::State;
use crate::job::JobRequest;
use crate::requests::Answered;
use crate::{CallError, Instance, app_control, apply_gpu, edit, job};

/// What a call that may edit gave: what it returned, and what it asked of
/// the host while it ran.
pub(crate) struct Reply {
    pub actions: Vec<Action>,
    pub edits: Vec<edit::Labeled>,
    pub job: Option<JobRequest>,
    /// What it asked of the app.
    pub requests: Vec<app_control::Request>,
    /// The GPU work it asked for, with the ids the plugin was given.
    pub asks: Vec<(u64, gw_plugin_api::Request)>,
    /// The document the call was made on, as it was.
    pub base: Base,
}

impl Reply {
    /// `actions`, with the edits and job the call that returned them asked
    /// for, taken out of `store`, so the next call starts with none.
    pub fn take(actions: Vec<Action>, base: Base, store: &mut Store<State>) -> Self {
        Self {
            actions,
            edits: edit::take(store),
            job: job::take(store),
            requests: app_control::take(store),
            asks: crate::requests::take(store),
            base,
        }
    }

    /// Whether it's for `doc`: not made on a document since closed. Its
    /// edits would be worked out on another scene.
    pub fn is_for(&self, doc: &Document) -> bool {
        self.base.document == doc.id()
    }
}

/// An answer for the frame hook to do.
pub(crate) struct Answer {
    /// Whose call it was (a menu item's label, a panel's title, a tool's
    /// name), to tag a failure in the status bar, and to name the undo
    /// step of a `one_step` answer.
    pub from: String,
    pub reply: Result<Reply, CallError>,
    /// Its edits and selections are made as one undo step, as a tool's
    /// hits are.
    pub one_step: bool,
    /// It answers the frame hook (`answered` for a job's end), so the
    /// hook asks for the requests it makes.
    pub to_hook: bool,
}

/// The answers the frame hook hasn't done yet, in the order their calls
/// were made.
pub(crate) struct Answers {
    send: mpsc::Sender<Answer>,
    receive: mpsc::Receiver<Answer>,
}

impl Answers {
    pub fn new() -> Self {
        let (send, receive) = mpsc::channel();
        Self { send, receive }
    }

    pub fn send(&self, answer: Answer) {
        // The receiver lives as long as the sender: it's in `self` too.
        let _ = self.send.send(answer);
    }

    /// What sends the reply to a call (from `from`) as an answer, on the
    /// plugin's thread.
    pub fn deliver(
        &self,
        from: &str,
        one_step: bool,
    ) -> impl FnOnce(Result<Reply, CallError>) + Send + 'static {
        self.deliver_as(from, one_step, false)
    }

    /// As [`Self::deliver`], for a call answering the frame hook if
    /// `to_hook`.
    pub fn deliver_as(
        &self,
        from: &str,
        one_step: bool,
        to_hook: bool,
    ) -> impl FnOnce(Result<Reply, CallError>) + Send + 'static {
        let (send, from) = (self.send.clone(), from.to_owned());
        move |reply| {
            // Dropped if the instance has gone meanwhile.
            let _ = send.send(Answer {
                from,
                reply,
                one_step,
                to_hook,
            });
        }
    }

    /// The oldest answer not done yet, if one has come. Never waits.
    fn next(&self) -> Option<Answer> {
        self.receive.try_recv().ok()
    }
}

/// The answer to one call, still to come: the receiving end of a channel
/// the call sends it to.
pub(crate) struct Pending<T>(mpsc::Receiver<T>);

/// A call's answer still to come, and what the call hands it to, which
/// goes with it to the plugin's thread.
pub(crate) fn pending<T: Send + 'static>() -> (impl FnOnce(T) + Send + 'static, Pending<T>) {
    let (send, receive) = mpsc::channel();
    // An answer no one waits for any more (its receiver dropped) is
    // dropped too.
    let deliver = move |answer| {
        let _ = send.send(answer);
    };
    (deliver, Pending(receive))
}

impl<T> Pending<T> {
    /// An answer that's there at once.
    #[cfg(test)]
    pub fn now(call: impl FnOnce() -> T) -> Self {
        let (send, receive) = mpsc::channel();
        let _ = send.send(call());
        Self(receive)
    }

    /// The answer, if it has come (and wasn't taken). Never waits.
    pub fn try_take(&self) -> Option<T> {
        self.0.try_recv().ok()
    }

    /// Waits for the answer: only for [`crate::WasmPlugin`]'s calls that
    /// return one, not the app's. `None` if it never comes (the plugin's
    /// thread stopped).
    pub fn wait(self) -> Option<T> {
        self.0.recv().ok()
    }
}

/// A call asked again whenever what its answer depends on (its key: the
/// document's revision, the plugin's changes) moves on, one at a time: a
/// panel's view, its overlay, a tool's options, the plugin's settings.
pub(crate) struct Asking<K, T> {
    /// The key of the last call asked.
    asked: Option<K>,
    waiting: Option<Pending<T>>,
}

impl<K: PartialEq, T> Default for Asking<K, T> {
    fn default() -> Self {
        Self {
            asked: None,
            waiting: None,
        }
    }
}

impl<K: PartialEq, T> Asking<K, T> {
    /// Asks (`ask`) for `key`, unless the last call was for it or one is
    /// still waiting: then it's asked once that one's answer has come.
    pub fn ask_for(&mut self, key: K, ask: impl FnOnce() -> Pending<T>) {
        if self.waiting.is_none() && self.asked.as_ref() != Some(&key) {
            self.asked = Some(key);
            self.waiting = Some(ask());
        }
    }

    /// The answer of the call waiting, once it has come.
    pub fn answer(&mut self) -> Option<T> {
        let answer = self.waiting.as_ref()?.try_take()?;
        self.waiting = None;
        Some(answer)
    }

    /// Asks again at the next [`Self::ask_for`], whatever its key. An
    /// answer still to come is dropped.
    pub fn again(&mut self) {
        self.asked = None;
        self.waiting = None;
    }
}

/// A plugin's frame hook: does its answers, keeps its settings up to date,
/// and asks the app for what no panel or tool waits for (a job's end, and
/// the GPU work asked for when it's heard).
pub(crate) struct WasmFrameHook {
    instance: Rc<Instance>,
    /// What it asked the app for and waits for: the id the app knows, the
    /// one the plugin knows, and whose it is (a job's name).
    asked: Vec<(RequestId, u64, String)>,
    /// The GPU work finished jobs handed back, to do once edits can be
    /// made.
    gpu: Vec<Action>,
    /// What finished jobs handed back, by the id of their end, until the
    /// app says they ended.
    results: HashMap<u64, Vec<u8>>,
}

impl WasmFrameHook {
    pub fn new(instance: Rc<Instance>) -> Self {
        Self {
            instance,
            asked: Vec::new(),
            gpu: Vec::new(),
            results: HashMap::new(),
        }
    }

    /// Takes what finished jobs handed back, and does their GPU work if
    /// edits can be made: about the document their edit left.
    fn take_ended_jobs(&mut self, ctx: &mut EditorContext<'_>) {
        for ended in self.instance.after_jobs.take() {
            self.gpu.extend(ended.gpu);
            if let Some(id) = ended.ended {
                self.results.insert(id, ended.result);
            }
        }
        if ctx.can_edit() {
            for action in self.gpu.drain(..) {
                apply_gpu(action, ctx);
            }
        }
    }

    /// Asks the app for the ends of the jobs the plugin waits for, and for
    /// the GPU work asked for while answering the hook (once edits can be
    /// made, as a selection's would be turned away).
    fn ask(&mut self, ctx: &mut EditorContext<'_>) {
        let watching = std::mem::take(&mut *self.instance.watching.borrow_mut());
        for (asked, name, handle) in watching {
            let id = RequestId::new();
            ctx.ask(id, Request::JobEnded(handle));
            self.asked.push((id, asked, name));
        }
        if ctx.can_edit() {
            let asks = std::mem::take(&mut *self.instance.hook_asks.borrow_mut());
            for (from, asked, request) in asks {
                let id = RequestId::new();
                ctx.ask(id, request);
                self.asked.push((id, asked, from));
            }
        }
    }
}

impl FrameHook for WasmFrameHook {
    fn frame(&mut self, ui: &egui::Context, ctx: &mut EditorContext<'_>) {
        let instance = &self.instance;
        // Answers sent from now on wake the UI; those sent before are
        // picked up by one more frame.
        let wake = &instance.calls.shared.wake;
        if wake.get().is_none() {
            wake.get_or_init(|| ui.clone());
            ui.request_repaint();
        }
        instance.refresh_settings();
        instance.adopt_left_answers();
        // A copy of the reference, so `doc` doesn't borrow `ctx`. The
        // frame's edits are made after it, one after the other, each against
        // the document as those before it left it.
        let doc = ctx.document();
        // A finished job's GPU work, before the answers that came while it
        // ran.
        self.take_ended_jobs(ctx);
        let instance = &self.instance;
        // Answers wait while edits can't be made (they'd be dropped), and
        // after one that starts a job, which keeps them from being made
        // until it ends.
        while ctx.can_edit()
            && let Some(answer) = instance.answers.next()
        {
            match answer.reply {
                Ok(reply) if !reply.is_for(doc) => {
                    log::info!("{}: dropped an answer for a closed document", answer.from);
                }
                Ok(reply) if answer.one_step => {
                    let Reply {
                        actions,
                        edits,
                        requests,
                        base,
                        ..
                    } = reply;
                    let done = edit::outcome(&answer.from, actions, edits, doc);
                    if let Some(edit::Labeled { label, edit }) = done.edit {
                        ctx.edit_named(Named {
                            name: label,
                            edit,
                            base,
                        });
                    }
                    if let Some(status) = done.status {
                        ctx.set_status(status);
                    }
                    // After the edit, as the GPU work is about the
                    // document it leaves.
                    for action in done.gpu {
                        apply_gpu(action, ctx);
                    }
                    for request in requests {
                        app_control::apply(request, ctx);
                    }
                }
                Ok(mut reply) => {
                    // Asked for by the panel, from its `ui`, so its answer
                    // comes to it; or by the hook, below.
                    instance.keep_asks(&answer.from, answer.to_hook, &mut reply);
                    if !instance.asks.borrow().is_empty() {
                        ui.request_repaint();
                    }
                    if instance.finish(reply, ctx) {
                        break;
                    }
                }
                Err(e) => ctx.set_status(format!("{}: {e}", answer.from)),
            }
        }
        // After the answers, which may have started a job to hear the end of.
        self.ask(ctx);
    }

    fn answered(
        &mut self,
        id: RequestId,
        answer: gw_plugin_api::Answer,
        ctx: &mut EditorContext<'_>,
    ) {
        // The job's GPU work and result are handed back when its edit is
        // made, before the app says it ended: done, and kept, first.
        self.take_ended_jobs(ctx);
        let Some(i) = self.asked.iter().position(|(asked, ..)| *asked == id) else {
            return;
        };
        let (_, asked, from) = self.asked.swap_remove(i);
        let answered = match answer.job() {
            Some(outcome) => {
                let result = self.results.remove(&asked).unwrap_or_default();
                Some(Answered::Job(outcome.clone(), result))
            }
            None => Answered::of(answer),
        };
        if let Some(answered) = answered {
            (self.instance).ask_answered(&from, true, asked, answered, ctx.document());
        }
    }

    /// Sends the calls the plugin's menu items, panels, tools and frame
    /// hook asked for this frame, with the document as its edits left it.
    fn after_frame(&mut self, _ui: &egui::Context, doc: Option<&Document>) {
        self.instance.send(doc);
    }

    /// Told to the plugin, if it hears events, with the next calls sent.
    fn on_events(&mut self, events: &[gw_plugin_api::AppEvent]) {
        self.instance.tell_events(events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A call whose answer comes when it's sent, as one made on another
    /// thread would.
    fn later<T>() -> (mpsc::Sender<T>, Pending<T>) {
        let (send, receive) = mpsc::channel();
        (send, Pending(receive))
    }

    #[test]
    fn a_call_is_asked_once_per_key_and_one_at_a_time() {
        let mut asking = Asking::<u32, &str>::default();
        let mut asked = 0;
        asking.ask_for(1, || {
            asked += 1;
            Pending::now(|| "one")
        });
        asking.ask_for(1, || unreachable!("asked for 1 already"));
        assert_eq!(asking.answer(), Some("one"));
        assert_eq!(asking.answer(), None, "taken");

        // While an answer is to come, a newer key waits for it.
        let (send, pending) = later();
        asking.ask_for(2, || pending);
        asking.ask_for(3, || unreachable!("one at a time"));
        assert_eq!(asking.answer(), None);
        send.send("two").unwrap();
        assert_eq!(asking.answer(), Some("two"));
        asking.ask_for(3, || Pending::now(|| "three"));
        assert_eq!(asking.answer(), Some("three"));

        // `again` asks for the same key once more, dropping what's to come.
        let (_send, pending) = later();
        asking.ask_for(4, || pending);
        asking.again();
        asking.ask_for(4, || Pending::now(|| "four"));
        assert_eq!(asking.answer(), Some("four"));
        assert_eq!(asked, 1);
    }
}
