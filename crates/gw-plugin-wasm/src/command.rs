//! A plugin's commands (`registrar.add-command`) as the app has them: the
//! `Command`s it shows, and recipes run. What the plugin said of one while it
//! registered answers all but its run, which is a job (`job.rs`): an instance
//! of its own, away from the UI.

use std::sync::Arc;

use gw_plugin_api::{
    ActiveObject, BarButton, Check, Command, CommandAbout, CommandInput, CommandPlace, Message,
    Param, ParamValues, Run,
};

use crate::instance::Template;
use crate::job::Task;
use crate::registry::{CommandSpec, Place};

/// One of a component's commands.
pub(crate) struct WasmCommand {
    spec: CommandSpec,
    params: &'static [Param<'static>],
    shortcuts: &'static [&'static str],
    template: Arc<Template>,
}

impl WasmCommand {
    pub(crate) fn new(spec: CommandSpec, template: Arc<Template>) -> Self {
        Self {
            params: spec.kept_params(),
            shortcuts: spec.kept_shortcuts(),
            spec,
            template,
        }
    }
}

impl Command for WasmCommand {
    fn about(&self) -> CommandAbout<'_> {
        let spec = &self.spec;
        let place = match &spec.place {
            Place::Rail(role) => CommandPlace::Panel(*role),
            Place::Menu(menu, group) => CommandPlace::Menu(*menu, group),
        };
        CommandAbout {
            order: spec.order,
            icon: &spec.icon,
            shortcuts: self.shortcuts,
            selection_bar: spec.bar.as_ref().map(|(label, order)| BarButton {
                label,
                order: *order,
                ..BarButton::new(&spec.icon)
            }),
            description: &spec.description,
            details: &spec.details,
            help: &spec.help,
            keywords: spec.keywords.kept(),
            ..CommandAbout::new(&spec.id, &spec.name, place)
        }
    }

    fn params(&self) -> &[Param<'_>] {
        self.params
    }

    fn defaults(&self) -> ParamValues {
        self.spec.defaults()
    }

    /// By what the plugin said it needs, as asking the plugin would hold up
    /// the UI for its answer.
    fn check(&self, input: &CommandInput<'_>, _values: &ParamValues) -> Check {
        Check {
            why_not: self.spec.why_not(input).map(Into::into),
            ..Check::default()
        }
    }

    fn run(&self, input: &CommandInput<'_>, values: &ParamValues) -> Result<Run, Message> {
        let active = match input.active_layer() {
            Some(layer) => ActiveObject::Layer(layer),
            None => ActiveObject::Scene,
        };
        let task = Task::command(self.spec.id.clone(), self.spec.lent(values)?, active);
        let doc = input.document().snapshot();
        let (template, name) = (Arc::clone(&self.template), self.spec.name.clone());
        Ok(Run::job(move |progress| {
            template.run_command(&name, task, doc, progress)
        }))
    }
}
