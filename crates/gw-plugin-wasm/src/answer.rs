//! Answers from a plugin, done after the call that asked for them.
//!
//! No call into a plugin is waited for where its answer is used: each
//! sends its answer to a channel, and what asked checks the channel each
//! frame. For now every call is still made on the UI thread and sends its
//! answer as soon as it returns, so the answer is there the same frame; a
//! call made on another thread later on would send it from there (and wake
//! the UI, `egui::Context::request_repaint`, so the next frame comes
//! without input), and nothing that uses the answers would change. See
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

use std::rc::Rc;
use std::sync::mpsc;

use gw_plugin_api::{EditorContext, FrameHook};
use wasmtime::Store;

use crate::bindings::gausswerk::plugin::types::Action;
use crate::host::State;
use crate::job::JobRequest;
use crate::{CallError, Instance, apply_gpu, edit, job};

/// What a call that may edit gave: what it returned, and what it asked of
/// the host while it ran.
pub(crate) struct Reply {
    pub actions: Vec<Action>,
    pub edits: Vec<edit::Edit>,
    pub job: Option<JobRequest>,
}

impl Reply {
    /// `actions`, with the edits and job the call that returned them asked
    /// for, taken out of `store`, so the next call starts with none.
    pub fn take(actions: Vec<Action>, store: &mut Store<State>) -> Self {
        Self {
            actions,
            edits: edit::take(store),
            job: job::take(store),
        }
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

    /// The oldest answer not done yet, if one has come. Never waits.
    fn next(&self) -> Option<Answer> {
        self.receive.try_recv().ok()
    }
}

/// The answer to one call, still to come: the receiving end of a channel
/// the call sends it to.
pub(crate) struct Pending<T>(mpsc::Receiver<T>);

impl<T> Pending<T> {
    /// Makes the call (`call`) now, on this thread: its answer is there at
    /// once.
    pub fn now(call: impl FnOnce() -> T) -> Self {
        let (send, receive) = mpsc::channel();
        // The receiver is still here.
        let _ = send.send(call());
        Self(receive)
    }

    /// The answer, if it has come (and wasn't taken). Never waits.
    pub fn try_take(&self) -> Option<T> {
        self.0.try_recv().ok()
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

/// A plugin's frame hook: does its answers, and keeps its settings
/// up to date.
pub(crate) struct WasmFrameHook {
    instance: Rc<Instance>,
}

impl WasmFrameHook {
    pub fn new(instance: Rc<Instance>) -> Self {
        Self { instance }
    }
}

impl FrameHook for WasmFrameHook {
    fn frame(&mut self, ctx: &mut EditorContext<'_>) {
        let instance = &self.instance;
        instance.refresh_settings();
        instance.adopt_left_answers();
        // A copy of the reference, so `commands` doesn't borrow `ctx`: the
        // frame's answers are made one after the other, each against the
        // document as those before it left it.
        let doc = ctx.document;
        let mut commands = edit::Commands::new(doc);
        // Answers wait while edits can't be made (they'd be dropped), and
        // after one that starts a job, which keeps them from being made
        // until it ends.
        while ctx.can_edit()
            && let Some(answer) = instance.answers.next()
        {
            match answer.reply {
                Ok(reply) if answer.one_step => {
                    let Reply { actions, edits, .. } = reply;
                    let done = edit::outcome(&answer.from, actions, edits, doc);
                    if let Some(command) = done.command {
                        ctx.execute(command);
                    }
                    if let Some(status) = done.status {
                        ctx.set_status(status);
                    }
                    // After the edit, as the GPU work is about the
                    // document it leaves.
                    for action in done.gpu {
                        apply_gpu(action, ctx);
                    }
                }
                Ok(reply) => {
                    if instance.finish(reply, ctx, &mut commands) {
                        break;
                    }
                }
                Err(e) => ctx.set_status(format!("{}: {e}", answer.from)),
            }
        }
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
