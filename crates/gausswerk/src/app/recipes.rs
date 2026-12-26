//! Runs recipes (File → Run Recipe): files of commands plugins registered
//! ([`Recipe`]), one after another on the open scene, each an undo step,
//! waiting for the jobs they start.

use std::collections::VecDeque;

use eframe::egui;
use gw_core::mesh::Id;
use gw_plugin_api::{CommandInput, Job, JobHandle, JobOutcome, Message, ReadyStep, Recipe, Run};

use super::GausswerkApp;
use super::toasts::Notice;

/// A recipe part of the way through its steps.
pub(super) struct Running {
    /// Its file's name.
    name: String,
    /// The document it runs on, by id: it ends if another is opened.
    document: Id,
    /// Those still to run.
    steps: VecDeque<ReadyStep>,
    /// How many ran or were left out.
    done: usize,
    /// The steps that couldn't run, each with why.
    skipped: Vec<String>,
    /// The job of the step before the next, which waits for it.
    job: Option<JobHandle>,
}

impl GausswerkApp {
    /// Why no recipe can start now.
    pub(super) fn why_no_recipe(&self) -> Option<String> {
        self.why_no_edit().or_else(|| {
            let running = self.recipe.as_ref()?;
            Some(format!("{} is running.", running.name))
        })
    }

    /// Starts the recipe `text`, from the file `name`, or says why it
    /// can't: a mistake in any step stops it before the first.
    pub(super) fn start_recipe(&mut self, name: &str, text: &str) {
        let ready = match self.why_no_recipe() {
            Some(why_not) => Err(why_not),
            None => Recipe::from_json(text).and_then(|r| r.ready(self.registry.commands())),
        };
        match (ready, self.session.document()) {
            (Ok(steps), Some(doc)) => {
                self.recipe = Some(Running {
                    name: name.to_owned(),
                    document: doc.id(),
                    steps: steps.into(),
                    done: 0,
                    skipped: Vec::new(),
                    job: None,
                });
            }
            (Ok(_), None) => {}
            (Err(why), _) => {
                let message = Message::new(format!("Couldn't run {name}.")).with_details(why);
                self.notify(Notice::Error, message);
            }
        }
    }

    /// Runs the recipe's next steps, up to one that starts a job. Called
    /// each frame, once the job that ended in it has made its edit.
    pub(super) fn advance_recipe(&mut self, ctx: &egui::Context) {
        let Some(mut recipe) = self.recipe.take() else {
            return;
        };
        let open = self.session.document().map(|doc| doc.id());
        if open != Some(recipe.document) {
            return;
        }
        if let Some(job) = &recipe.job {
            match job.outcome() {
                None => {
                    self.recipe = Some(recipe);
                    return;
                }
                Some(JobOutcome::Done(_)) => recipe.job = None,
                // The job's own notice says why.
                Some(_) => {
                    let left = recipe.steps.len();
                    let text = match left {
                        0 => format!("{} stopped at its last step.", recipe.name),
                        _ => format!("{} stopped with {} left.", recipe.name, steps(left)),
                    };
                    self.notify(Notice::Info, text);
                    return;
                }
            }
        }
        while self.can_edit() && recipe.job.is_none() {
            let Some(step) = recipe.steps.pop_front() else {
                self.report_recipe(recipe);
                return;
            };
            recipe.done += 1;
            match self.run_step(ctx, &step) {
                Ok(Stepped::Made) => {}
                Ok(Stepped::Job(handle)) => recipe.job = Some(handle),
                Ok(Stepped::Skipped(why)) => recipe.skipped.push(why),
                Err(why) => {
                    let text = format!("{} stopped at step {}.", recipe.name, recipe.done);
                    self.notify(
                        Notice::Error,
                        Message::new(text).with_details(why.to_string()),
                    );
                    return;
                }
            }
        }
        // Waits for its job, or for what holds edits back for the moment (a
        // project being saved).
        self.recipe = Some(recipe);
    }

    /// Runs `step` on the scene.
    fn run_step(&mut self, ctx: &egui::Context, step: &ReadyStep) -> Result<Stepped, Message> {
        let Some(doc) = self.session.document() else {
            return Err("There's no scene.".into());
        };
        let input = CommandInput::new(doc);
        let name = step.command.about().name;
        if let Some(why_not) = step.command.check(&input, &step.values).why_not {
            return Ok(Stepped::Skipped(format!("{name}: {why_not}")));
        }
        match step.command.run(&input, &step.values)? {
            Run::Edit(name, edit) => {
                self.edit(name, *edit);
                Ok(Stepped::Made)
            }
            Run::Job(work) => {
                let handle = JobHandle::default();
                let job = Job {
                    name: name.to_owned(),
                    handle: handle.clone(),
                    work,
                };
                self.run_job(ctx, job);
                Ok(Stepped::Job(handle))
            }
        }
    }

    /// Says that `recipe` ran to its end, and what it left out.
    fn report_recipe(&mut self, recipe: Running) {
        let Running {
            name,
            done,
            skipped,
            ..
        } = recipe;
        if skipped.is_empty() {
            self.notify(Notice::Done, format!("Ran {name}: {}.", steps(done)));
        } else {
            let text = format!(
                "Ran {name}, but left out {} of {done}.",
                steps(skipped.len())
            );
            let message = Message::new(text).with_details(skipped.join("\n"));
            self.notify(Notice::Warning, message);
        }
    }
}

/// `n` steps, in words.
fn steps(n: usize) -> String {
    format!("{n} step{}", if n == 1 { "" } else { "s" })
}

/// What running a step came to.
enum Stepped {
    /// Its edit is made.
    Made,
    /// It started this job.
    Job(JobHandle),
    /// It couldn't run on the scene as it is, for this reason.
    Skipped(String),
}
