//! What had a plugin called: the user, or something that happened in the app
//! (`events.on-event`), which limits what the call may ask for. It goes
//! with what the call asks to the job or the `answered` that comes of it
//! ([`Seen`](crate::seen::Seen), [`Caller`](crate::answer::Caller)).
//!
//! An event answered with something that's told as an event itself could go
//! on for good, one plugin answering itself or two each other. So what
//! answers an edit joins its undo step, which isn't told; what answers
//! another tool sets none; and the rest can't be answered with edits.

use gw_plugin_api::AppEvent;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Cause {
    /// The user, or a scene opened: edits are undo steps of their own.
    #[default]
    User,
    /// An edit: edits join its undo step.
    Edit,
    /// An undo, a redo, an edit about to be replaced or a save, which an edit would spoil (what's there
    /// to redo would go, and what's saved be unsaved), or a scene closed.
    Settled,
    /// Another tool.
    Tool,
}

impl Cause {
    pub(crate) fn of(event: &AppEvent) -> Self {
        match event {
            AppEvent::Opened { .. } => Self::User,
            AppEvent::Edited { .. } => Self::Edit,
            AppEvent::ToolChanged { .. } => Self::Tool,
            _ => Self::Settled,
        }
    }

    /// Whether edits join the last undo step.
    pub(crate) fn joins(self) -> bool {
        self == Self::Edit
    }

    /// Why no edits can be made, if they can't.
    pub(crate) fn why_no_edits(self) -> Option<&'static str> {
        match self {
            Self::User | Self::Edit => None,
            Self::Settled | Self::Tool => {
                Some("only `opened` and `edited` can be answered with edits")
            }
        }
    }
}
