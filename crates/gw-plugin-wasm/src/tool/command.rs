//! A tool made a command with handles (`tool.set-command`): its main action,
//! as the `commands` export last said.

use gw_plugin_api::CommandAction;

use crate::answer::{Asking, Pending};
use crate::{CallError, Instance};

/// What a call of `commands.action` gave: none without a label.
type Said = Result<Option<CommandAction>, CallError>;

/// A tool's main action, kept from the plugin's last answer.
pub(super) struct MainAction {
    /// What it said, or why it couldn't.
    said: Result<Option<CommandAction>, String>,
    /// `said`, asked for again after each change to the document and the
    /// plugin, as a tool's options are.
    asking: Asking<(u64, u64), Said>,
}

impl Default for MainAction {
    fn default() -> Self {
        Self {
            said: Ok(None),
            asking: Asking::default(),
        }
    }
}

impl MainAction {
    /// Asks for it again (`ask`) if it's out of date for `key`, the
    /// document's revision and the plugin's changes, and takes the answer
    /// once it has come.
    pub(super) fn refresh(&mut self, key: (u64, u64), ask: impl FnOnce() -> Pending<Said>) {
        self.asking.ask_for(key, ask);
        if let Some(answer) = self.asking.answer() {
            self.said = answer.map_err(|e| e.to_string());
        }
    }

    /// The action to show for the tool `name`. Always one, as that's what
    /// makes the app show the command panel: disabled, with why, while
    /// there's none to run.
    pub(super) fn shown(&self, name: &str, instance: &Instance) -> CommandAction {
        let cannot = |why: &str| CommandAction {
            why_not: Some(why.to_owned()),
            ..CommandAction::new(name)
        };
        if let Some(why) = instance.broken() {
            return cannot(&format!("The plugin stopped ({why})"));
        }
        match &self.said {
            Ok(Some(action)) => action.clone(),
            Ok(None) => cannot("The plugin hasn't said what it does yet."),
            Err(why) => cannot(why),
        }
    }
}
