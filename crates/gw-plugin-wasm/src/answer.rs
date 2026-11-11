//! Answers from a plugin, done after the call that asked for them.
//!
//! A menu item or a panel's event doesn't make its edits as it's called:
//! the plugin's answer (what it returned, and the edits and job it asked
//! for while it ran) is sent to a channel, and the plugin's frame hook
//! ([`WasmFrameHook`]) makes the edits of the answers it finds there, once
//! a frame. Every call is still made on the UI thread and sends its answer
//! as soon as it returns, so the hook finds it the same frame; a call made
//! on another thread later on would send it from there, and nothing else
//! would change. See `docs/design/sandboxed-plugins.md`, "Calls off the UI
//! thread".

use std::rc::Rc;
use std::sync::mpsc;

use gw_plugin_api::{EditorContext, FrameHook};
use wasmtime::Store;

use crate::bindings::gausswerk::plugin::types::Action;
use crate::host::State;
use crate::job::JobRequest;
use crate::{CallError, Instance, edit, job};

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

/// The answer to a menu item or a panel's event.
pub(crate) struct Answer {
    /// Whose call it was (a menu item's label, a panel's title), to tag a
    /// failure in the status bar.
    pub from: String,
    pub reply: Result<Reply, CallError>,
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

/// A plugin's frame hook: does its answers.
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
        // A copy of the reference, so `commands` doesn't borrow `ctx`: the
        // frame's answers are made one after the other, each against the
        // document as those before it left it.
        let doc = ctx.document;
        let mut commands = edit::Commands::new(doc);
        // Answers wait while edits can't be made (they'd be dropped), and
        // after one that starts a job, which keeps them from being made
        // until it ends.
        while ctx.can_edit()
            && let Some(answer) = self.instance.answers.next()
        {
            match answer.reply {
                Ok(reply) => {
                    if self.instance.finish(reply, ctx, &mut commands) {
                        break;
                    }
                }
                Err(e) => ctx.set_status(format!("{}: {e}", answer.from)),
            }
        }
    }
}
