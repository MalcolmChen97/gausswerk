//! The instance handle's calls into a plugin's panels: their widgets,
//! section rows, a command's action and run, and what's drawn over the
//! viewport, each made on the plugin's thread and answered a frame or more
//! later.

use gw_plugin_api::{CommandAction, RunState};

use super::{CallError, Instance, NO_PANELS, On, Owner, Running, lending, painting};
use crate::allowing;
use crate::answer::{Caller, Pending, pending};
use crate::engine::Resource;
use crate::viewport::{Camera, HandleDrag, Mark};
use crate::widget::{Event, Row, Widget};

impl Instance {
    /// What section `panel`'s row says, whose answer is to come: an empty
    /// row from a plugin without `sections`.
    pub(crate) fn ask_row(&self, panel: &str) -> Pending<Result<Row, CallError>> {
        let panel = panel.to_owned();
        self.ask_flat(self.view_ticks, On::Document, move |running, doc| {
            let Running {
                store, sections, ..
            } = running;
            let Some(sections) = sections.as_ref() else {
                return Ok(Ok(Row::default()));
            };
            store.data_mut().ui.lend_row();
            let rowed = crate::engine::now(sections.call_row(
                &mut *store,
                &panel,
                Resource::new_borrow(0),
                doc,
            ));
            let row = store.data_mut().ui.take_row();
            Ok(rowed?.map(|()| row).map_err(CallError::Plugin))
        })
    }

    /// Resets section `panel`, `from`, and sends what it asks for to the
    /// frame hook.
    pub(crate) fn ask_reset(&self, from: &Caller, panel: &str) {
        let panel = panel.to_owned();
        let call = move |Running {
                             store, sections, ..
                         }: &mut Running,
                         doc| {
            let Some(sections) = sections.as_ref() else {
                return Ok(Err("the plugin doesn't export `sections`".into()));
            };
            allowing(store, |store| {
                crate::engine::now(sections.call_reset(store, &panel, doc))
            })
        };
        self.call_editing(call, self.answers.deliver(from, false));
    }

    /// What command `panel`'s main action is, whose answer is to come: none
    /// from a plugin without `commands`.
    pub(crate) fn ask_action(
        &self,
        panel: &str,
    ) -> Pending<Result<Option<CommandAction>, CallError>> {
        let panel = panel.to_owned();
        self.ask_flat(self.view_ticks, On::Document, move |running, doc| {
            let Running {
                store, commands, ..
            } = running;
            let Some(commands) = commands.as_ref() else {
                return Ok(Ok(None));
            };
            store.data_mut().ui.lend_action();
            let said = crate::engine::now(commands.call_action(
                &mut *store,
                &panel,
                Resource::new_borrow(0),
                doc,
            ));
            let action = store.data_mut().ui.take_action();
            Ok(said?.map(|()| action).map_err(CallError::Plugin))
        })
    }

    /// Runs the main action of the command `id`, the panel or tool `from`,
    /// and sends what it asks for to the frame hook.
    pub(crate) fn ask_run(&self, from: &Caller, id: &str) {
        let id = id.to_owned();
        let call = move |Running {
                             store, commands, ..
                         }: &mut Running,
                         doc| {
            let Some(commands) = commands.as_ref() else {
                return Ok(Err("the plugin doesn't export `commands`".into()));
            };
            allowing(store, |store| {
                crate::requests::by_the_user(store, |store| {
                    crate::engine::now(commands.call_run_action(store, &id, doc))
                })
            })
        };
        self.set_run(from, RunState::Working);
        self.call_editing(call, self.answers.deliver_run(from));
    }

    /// Where the last run of `command`, a panel or a tool, is.
    pub(crate) fn run_state(&self, command: &Owner) -> RunState {
        self.runs.borrow().get(command).cloned().unwrap_or_default()
    }

    /// Notes that the frame hook has done the answer of `from`'s run, or
    /// why it failed.
    pub(crate) fn run_answered(&self, from: &Caller, failed: Option<String>) {
        self.set_run(from, failed.map_or(RunState::Made, RunState::Failed));
    }

    fn set_run(&self, from: &Caller, state: RunState) {
        if let Some(command) = &from.owner {
            self.runs.borrow_mut().insert(command.clone(), state);
        }
    }

    /// Tells section `panel`, `from`, where the drag of one of its handles
    /// took it, and sends what it asks for to the frame hook.
    pub(crate) fn ask_handle_moved(&self, from: &Caller, panel: &str, drag: HandleDrag) {
        let panel = panel.to_owned();
        let call = move |Running {
                             store, sections, ..
                         }: &mut Running,
                         doc| {
            let Some(sections) = sections.as_ref() else {
                return Ok(Err("the plugin doesn't export `sections`".into()));
            };
            lending(
                store,
                |state| {
                    state.view.handle_drag = Some(drag);
                    state.edit.may_preview = true;
                },
                |store| {
                    allowing(store, |store| {
                        let drag = Resource::new_borrow(0);
                        crate::engine::now(sections.call_handle_moved(store, &panel, drag, doc))
                    })
                },
            )
        };
        self.call_editing(call, self.answers.deliver(from, false));
    }

    /// Tells panel `panel`, `from`, what the user did, and sends the answer
    /// to the frame hook. What it returns says when the call has run.
    pub(crate) fn ask_update(&self, from: &Caller, panel: &str, event: &Event) -> Pending<()> {
        let answer = self.answers.deliver(from, false);
        let (ran, running) = pending();
        self.update(panel, event, move |reply| {
            answer(reply);
            ran(());
        });
        running
    }

    /// Asks for panel `panel`'s widgets, or why they can't be shown.
    pub(crate) fn ask_view(&self, panel: &str) -> Pending<Result<Vec<Widget>, CallError>> {
        let panel = panel.to_owned();
        self.ask_flat(self.view_ticks, On::Document, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            store.data_mut().ui.begin();
            let viewed = crate::engine::now(panels.call_view(
                &mut *store,
                &panel,
                Resource::new_borrow(0),
                doc,
            ));
            let widgets = store.data_mut().ui.end();
            Ok(viewed?.and(widgets).map_err(CallError::Plugin))
        })
    }

    /// Asks for panel `panel`'s marks in the viewport, as `camera` sees
    /// the scene: none keeps those drawn.
    pub(crate) fn ask_overlay(
        &self,
        panel: &str,
        camera: Camera,
    ) -> Pending<Result<Option<Vec<Mark>>, CallError>> {
        let panel = panel.to_owned();
        self.ask_flat(self.view_ticks, On::Document, move |running, doc| {
            let Running { store, panels, .. } = running;
            let panels = panels.as_ref().expect(NO_PANELS);
            let marks = lending(
                store,
                |state| state.view.camera = Some(camera),
                |store| {
                    painting(store, |store| {
                        let (camera, painter) = (Resource::new_borrow(0), Resource::new_borrow(0));
                        crate::engine::now(panels.call_overlay(store, &panel, camera, painter, doc))
                    })
                },
            )?;
            Ok(marks.map_err(CallError::Plugin))
        })
    }
}
