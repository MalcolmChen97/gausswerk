//! What a plugin makes of what happens in the app (`events.on-event`).

use gw_plugin_api::AppEvent;

use super::*;

/// `plugin`, with its menu item `label` run on `doc`.
fn registry_after(plugin: Option<WasmPlugin>, label: &str, doc: &Document) -> Option<Registry> {
    let mut registry = Registry::default();
    registry.register(plugin?);
    run_in_app(&mut registry, label, doc).expect("it runs");
    Some(registry)
}

fn edited() -> AppEvent {
    AppEvent::Edited {
        name: "Select All".into(),
    }
}

/// Tells the plugin of `event`, for what it answers.
fn answers(registry: &mut Registry, event: AppEvent, doc: &Document) -> Vec<ToolAction> {
    registry.frame_hooks_mut()[0].on_events(&[event]);
    frames(registry, doc)
}

/// The frame that sends the calls asked for, and the next, which does their
/// answers.
fn frames(registry: &mut Registry, doc: &Document) -> Vec<ToolAction> {
    let mut actions = Vec::new();
    for _ in 0..2 {
        with_context(doc, &mut actions, |mut ctx| {
            frame_hooks_alone(registry, &mut ctx)
        });
    }
    actions
}

fn said(actions: &[ToolAction]) -> Option<&str> {
    actions.iter().find_map(|a| match a {
        ToolAction::Say(status) => Some(status.as_str()),
        _ => None,
    })
}

/// Keep Faint Splats Out answers a selection with one that takes the faint
/// ones out of it, in its undo step.
#[test]
fn an_edit_answered_is_one_undo_step() {
    let mut doc = document();
    let Some(mut registry) = registry_after(load(limits()), "Keep Faint Splats Out", &doc) else {
        return;
    };
    let mut history = History::default();
    let all = Edit::Select {
        splats: Splats::All,
        mode: SelectionMode::Set,
    };
    let all = Named::new("Select All", all, &doc);
    assert_eq!(history.apply(&mut doc, all), Ok(true));
    // All but the hidden one.
    assert_eq!(doc.selected_count(), SPLATS - 1);

    let answer = the_edit(answers(&mut registry, edited(), &doc));
    assert!(answer.joins);
    assert_eq!(history.apply(&mut doc, answer), Ok(true));
    assert!(doc.is_selected(1) && !doc.is_selected(3));
    assert_eq!(history.done_names().collect::<Vec<_>>(), ["Select All"]);
    assert!(history.undo(&mut doc));
    assert_eq!((doc.selected_count(), history.undo_name()), (0, None));

    // An undo isn't answered, nor anything once it's off.
    let undone = AppEvent::Undone {
        name: "Select All".into(),
    };
    assert!(history.redo(&mut doc));
    assert!(answers(&mut registry, undone, &doc).is_empty());
    run_in_app(&mut registry, "Keep Faint Splats Out", &doc).expect("it runs");
    assert!(answers(&mut registry, edited(), &doc).is_empty());
}

/// What an event may be answered with goes by what happened: in `on-event`,
/// in a job it starts and in the `answered` that tells its end.
#[test]
fn what_an_event_may_be_answered_with_goes_by_what_happened() {
    let doc = document();
    let Some(mut registry) = registry_after(load_tests(limits()), "Answer Events", &doc) else {
        return;
    };
    const NO_EDITS: &str = "only `opened` and `edited` can be answered with edits";
    const NO_STEP: &str = "a `replace-step` can't answer an edit, whose step edits join";
    const NO_PREVIEW: &str = "a preview can only be opened during";
    const NO_MOVE: &str = "`commit-transform` can't answer an edit";
    const NO_TOOL: &str = "`tool-changed` can't be answered with `set-tool`";
    const NO_DIALOG: &str = "file dialog";
    let name = || "it".to_owned();
    let undone = AppEvent::Undone { name: name() };
    let replaced = AppEvent::Replaced { name: name() };
    let opened = AppEvent::Opened { name: name() };
    let tool = AppEvent::ToolChanged { tool: None };
    let saved = AppEvent::Saved { path: name() };
    // Whether an edit is made, and joins; then what each thing says:
    // hiding, a replaced step, a preview, a transform, a tool, a dialog.
    let no_edits = [NO_EDITS, NO_EDITS, NO_EDITS, NO_EDITS, "done", NO_DIALOG];
    let no_tool = [NO_EDITS, NO_EDITS, NO_EDITS, NO_EDITS, NO_TOOL, NO_DIALOG];
    let joining = ["done", NO_STEP, NO_PREVIEW, NO_MOVE, "done", NO_DIALOG];
    let own = ["done", "done", NO_PREVIEW, "done", "done", NO_DIALOG];
    for (event, joins, expected) in [
        (edited(), Some(true), joining),
        (opened, Some(false), own),
        (undone, None, no_edits),
        (replaced, None, no_edits),
        (saved, None, no_edits),
        (tool, None, no_tool),
    ] {
        let mut actions = answers(&mut registry, event.clone(), &doc);
        let status = said(&actions).expect("a status").to_owned();
        let said: Vec<&str> = status.split("; ").collect();
        assert_eq!(said.len(), expected.len(), "{event:?}: {status}");
        for (said, expected) in said.iter().zip(expected) {
            assert!(said.contains(expected), "{event:?}: {said}, not {expected}");
        }
        let joined = |actions: &[ToolAction]| {
            actions.iter().find_map(|a| match a {
                ToolAction::Edit(named) => Some(named.joins),
                _ => None,
            })
        };
        assert_eq!(joined(&actions), joins, "{event:?}");

        let job = take_job(&mut actions).expect("a job asked for");
        match (run_job(job, None), joins) {
            (Ok(output), Some(joins)) => {
                assert!(output.edit.is_some());
                assert_eq!(output.joins, joins, "{event:?}");
            }
            (Err(JobError::Failed(why)), None) => assert_eq!(why.text, NO_EDITS),
            _ => panic!("{event:?}: the job's edit goes as the event's"),
        }
        let ended = actions.iter().find_map(|a| match a {
            ToolAction::Ask {
                id,
                request: Request::JobEnded(_),
                ..
            } => Some(*id),
            _ => None,
        });
        let ended = ended.expect("its end asked for");
        with_context(&doc, &mut actions, |mut ctx| {
            ctx.set_asker(Some(Asker::Hook(0)));
            let done = Answer::Job(JobOutcome::Done(String::new()));
            registry.frame_hooks_mut()[0].answered(ended, done, &mut ctx);
        });
        let actions = frames(&mut registry, &doc);
        assert_eq!(joined(&actions), joins, "{event:?}");
        if joins.is_none() {
            assert_eq!(said_failed(&actions), Some(NO_EDITS), "{event:?}");
        }
    }
}

/// What `answered` failed with, after the plugin's name.
fn said_failed(actions: &[ToolAction]) -> Option<&str> {
    said(actions)?.split_once(": ").map(|(_, why)| why)
}

/// With no scene open, a plugin hears what happens all the same.
#[test]
fn a_plugin_hears_of_a_scene_closed_with_none_open() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    registry.frame_hooks_mut()[0].on_events(&[AppEvent::Closed]);
    send_calls(&mut registry, &egui::Context::default(), None);
    let actions = run_in_app(&mut registry, "Events Heard", &document()).expect("it runs");
    assert_eq!(said(&actions), Some("Closed"));
}
