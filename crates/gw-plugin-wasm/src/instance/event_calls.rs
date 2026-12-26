//! The calls that tell a plugin what happened in the app.

use gw_plugin_api::AppEvent;

use super::{CallError, Instance, On, Reply, Running, lending};
use crate::allowing;
use crate::answer::Caller;
use crate::cause::Cause;
use crate::engine::{Resource, Store};
use crate::host::State;

/// `event` as the WIT file's `app-event` names it (its kind and name), if
/// it's of a kind the file names.
pub(crate) fn app_event(event: &AppEvent) -> Option<(String, Option<String>)> {
    use AppEvent as E;
    let (kind, name) = match event {
        E::Opened { name } => ("opened", Some(name.clone())),
        E::Closed => ("closed", None),
        E::Edited { name } => ("edited", Some(name.clone())),
        E::Undone { name } => ("undone", Some(name.clone())),
        E::Replaced { name } => ("replaced", Some(name.clone())),
        E::Redone { name } => ("redone", Some(name.clone())),
        E::Saved { path } => ("saved", Some(path.clone())),
        E::ToolChanged { tool } => ("tool-changed", tool.clone()),
        _ => return None,
    };
    Some((kind.into(), name))
}

/// The kinds [`app_event`] gives, for `wit/names.txt`'s `[event]` set, from
/// an event of each (the app's `conventions/enums.rs` finds one missing).
#[cfg(test)]
pub(crate) fn event_kinds() -> Vec<String> {
    use AppEvent as E;
    let events = [
        E::Opened { name: "a".into() },
        E::Closed,
        E::Edited { name: "a".into() },
        E::Undone { name: "a".into() },
        E::Replaced { name: "a".into() },
        E::Redone { name: "a".into() },
        E::Saved { path: "a".into() },
        E::ToolChanged { tool: None },
    ];
    events
        .iter()
        .map(|e| app_event(e).expect("a kind the WIT names").0)
        .collect()
}

impl Instance {
    /// Tells the plugin what happened in the app, if it hears events: those
    /// of the kinds the WIT file names, one call each, whose answers go to
    /// the frame hook. A change, as they may change what its panels show.
    pub(crate) fn tell_events(&self, events: &[AppEvent]) {
        if !self.hears_events {
            return;
        }
        for event in events {
            if let Some(named) = app_event(event) {
                self.changed();
                self.tell_event(named, Cause::of(event));
            }
        }
    }

    /// Tells the plugin of `event` (its kind and name), and sends what it
    /// asks for to the frame hook. With no document open, it can ask for
    /// nothing. Its error is logged: the user did nothing that it's about.
    fn tell_event(&self, event: (String, Option<String>), cause: Cause) {
        let call = move |running: &mut Running, doc| {
            let Running {
                store,
                events: guest,
                ..
            } = running;
            let guest = guest
                .as_ref()
                .expect("only plugins that hear events are told");
            let open = crate::host::DOCUMENT.is_set();
            let doc = open.then_some(doc);
            let lend = |state: &mut State| {
                state.event = Some(event);
                state.seen.cause = cause;
            };
            let told = lending(store, lend, |store| {
                let tell = |store: &mut Store<State>| {
                    crate::engine::now(guest.call_on_event(store, Resource::new_borrow(0), doc))
                };
                if open {
                    allowing(store, tell)
                } else {
                    tell(store)
                }
            })?;
            if let Err(e) = &told {
                log::warn!("[{}] on-event: {e}", store.data().name);
            }
            Ok(match told {
                Ok(()) if open => Some(Reply::take(crate::host::base()?, store)),
                _ => None,
            })
        };
        let from = Caller::event(&self.template.name, cause);
        let answer = self.answers.deliver(&from, false);
        // A trap is logged, and switches the plugin off.
        let deliver = |reply: Result<Option<Reply>, CallError>| {
            if let Ok(Some(reply)) = reply {
                answer(Ok(reply));
            }
        };
        self.call(self.ticks, On::DocumentIfOpen, call, deliver);
    }
}
