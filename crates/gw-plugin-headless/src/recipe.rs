//! Recipes: files of commands to run one after another.

use std::sync::Arc;

use gw_core::progress::Progress;
use gw_core::{Document, History, Named};
use serde::{Deserialize, Serialize};

use crate::param::ParamValues;
use crate::{Command, CommandInput, Commands, JobError, JobOutput, Message, Run, command_values};

/// The version of the format this reads and writes.
const VERSION: u32 = 1;

/// Commands and their values, in the order they run. Its file is JSON:
/// `{"recipe": 1, "steps": [{"command": "gausswerk.decimate/decimate",
/// "with": {"percent": 25}}]}`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// The format's version.
    recipe: u32,
    pub steps: Vec<RecipeStep>,
}

/// A command of a [`Recipe`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RecipeStep {
    /// The command's full id: one without its plugin's would stop being the
    /// only one once another plugin has it too.
    pub command: String,
    /// What it's given; the rest is at its defaults.
    #[serde(default)]
    pub with: ParamValues,
}

/// A step ready to run: its values are all there, and checked.
#[derive(Clone)]
pub struct ReadyStep {
    pub command: Arc<dyn Command>,
    pub values: ParamValues,
}

/// What came of a step run without the app ([`ReadyStep::run_on`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepDone {
    /// It ran: what it says it did, which may be nothing, and what it left
    /// out if anything.
    Ran {
        message: String,
        warning: Option<Message>,
    },
    /// It couldn't run on the document as it is, for this reason
    /// ([`crate::Check::why_not`]).
    Skipped(String),
}

impl ReadyStep {
    /// Runs it on `doc` here and now, as the app would but without a GPU
    /// or an undo step.
    pub fn run_on(&self, doc: &mut Document, progress: &Progress) -> Result<StepDone, Message> {
        let input = CommandInput::new(doc);
        if let Some(why_not) = self.command.check(&input, &self.values).why_not {
            return Ok(StepDone::Skipped(why_not));
        }
        let output = match self.command.run(&input, &self.values)? {
            Run::Edit(name, edit) => JobOutput::edit(name, *edit),
            Run::Job(work) => work(progress).map_err(|e| match e {
                JobError::Failed(why) => why,
                JobError::Cancelled => "It was cancelled.".into(),
            })?,
        };
        if output.refine.is_some() {
            return Err("It needs the GPU, which isn't there.".into());
        }
        if let Some((name, edit)) = output.edit {
            let named = Named::new(name, edit, doc);
            // What the history keeps for undo goes with it.
            History::default()
                .apply(doc, named)
                .map_err(|e| Message::new(e.to_string()))?;
        }
        Ok(StepDone::Ran {
            message: output.message,
            warning: output.warning,
        })
    }
}

impl Recipe {
    pub fn new(steps: Vec<RecipeStep>) -> Self {
        Self {
            recipe: VERSION,
            steps,
        }
    }

    /// Reads a recipe's file.
    pub fn from_json(text: &str) -> Result<Self, String> {
        // The version alone first: another one may have other fields.
        #[derive(Deserialize)]
        struct Version {
            recipe: u32,
        }
        let wrong = |e: serde_json::Error| format!("not a recipe: {e}");
        let Version { recipe } = serde_json::from_str(text).map_err(wrong)?;
        if recipe != VERSION {
            return Err(format!(
                "a recipe of version {recipe}, where this reads version {VERSION}"
            ));
        }
        serde_json::from_str(text).map_err(wrong)
    }

    /// Its steps with their commands and all their values, or what's wrong
    /// with the first that has a mistake: checked together, so that no step
    /// runs before a mistake in a later one is found.
    pub fn ready(&self, commands: &Commands) -> Result<Vec<ReadyStep>, String> {
        let step = |(i, step): (usize, &RecipeStep)| {
            let id = &step.command;
            let says = |e: String| format!("step {}, {id}: {e}", i + 1);
            let command = commands
                .get(id)
                .ok_or_else(|| says("there's no such command".into()))?;
            let values = command_values(command.as_ref(), &step.with).map_err(says)?;
            Ok(ReadyStep {
                command: command.clone(),
                values,
            })
        };
        self.steps.iter().enumerate().map(step).collect()
    }
}

#[cfg(test)]
mod tests {
    use gw_core::Edit;

    use super::*;
    use crate::{
        CommandAbout, CommandPlace, Param, ParamKind, ParamRange, command_problems, to_values,
    };

    #[derive(Serialize)]
    struct Settings {
        size: f32,
    }

    /// A command named by its id.
    struct Named(&'static str);

    impl Command for Named {
        fn about(&self) -> CommandAbout<'_> {
            CommandAbout::new(self.0, self.0, CommandPlace::Own)
        }

        fn params(&self) -> &[Param<'_>] {
            const {
                &[Param::new(
                    "size",
                    "Size",
                    ParamKind::Number(ParamRange::new(0.0, 1.0)),
                )]
            }
        }

        fn defaults(&self) -> ParamValues {
            to_values(&Settings { size: 0.1 })
        }

        fn run(&self, _: &CommandInput<'_>, _: &ParamValues) -> Result<Run, Message> {
            Ok(Run::edit("Nothing", Edit::Batch(Vec::new())))
        }
    }

    fn commands() -> Commands {
        let mut commands = Commands::default();
        commands.add("test.a", Arc::new(Named("grow")));
        commands.add("test.a", Arc::new(Named("shrink")));
        commands.add("test.b", Arc::new(Named("grow")));
        commands
    }

    #[test]
    fn a_recipe_is_checked_before_it_runs() {
        assert_eq!(command_problems(&Named("grow")), Vec::<String>::new());
        let ready = |steps: &str| {
            Recipe::from_json(&format!(r#"{{"recipe": 1, "steps": [{steps}]}}"#))
                .and_then(|r| r.ready(&commands()))
        };
        let steps = ready(
            r#"{"command": "test.b/grow", "with": {"size": 1}}, {"command": "test.a/shrink"}"#,
        );
        let sizes: Vec<_> = steps
            .expect("fits")
            .iter()
            .map(|s| s.values["size"].as_f64().expect("a number") as f32)
            .collect();
        assert_eq!(sizes, [1.0, 0.1]);
        for (steps, says) in [
            (
                r#"{"command": "grow"}"#,
                "step 1, grow: there's no such command",
            ),
            (
                r#"{"command": "test.a/grow"}, {"command": "test.b/grow", "with": {"size": 2}}"#,
                "step 2, test.b/grow: `size` is",
            ),
            (r#"{"command": "test.a/grow", "wiht": {}}"#, "unknown field"),
        ] {
            let error = ready(steps).err().expect(steps);
            assert!(error.contains(says), "{error}");
        }
        let error = Recipe::from_json(r#"{"recipe": 2, "stages": []}"#).expect_err("newer");
        assert!(error.contains("version 2"), "{error}");
    }

    #[test]
    fn a_recipe_reads_back_as_written() {
        let recipe = Recipe::new(vec![RecipeStep {
            command: "test.a/grow".into(),
            with: to_values(&Settings { size: 0.5 }),
        }]);
        let text = serde_json::to_string(&recipe).expect("JSON");
        assert_eq!(Recipe::from_json(&text), Ok(recipe));
    }

    #[test]
    fn a_command_goes_by_its_own_id_where_no_other_has_it() {
        let commands = commands();
        let found = |name: &str| commands.find(name).map(|(id, _)| id.to_string());
        assert_eq!(found("shrink"), Ok("test.a/shrink".into()));
        assert_eq!(found("test.b/grow"), Ok("test.b/grow".into()));
        assert!(found("grow").is_err_and(|e| e.contains("test.a/grow or test.b/grow")));
        assert!(found("melt").is_err());
    }
}
