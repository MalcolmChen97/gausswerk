//! Jobs: what they hand back for the GPU, cancelling, and where they may be
//! asked for from.

use super::*;

#[test]
fn a_panels_job_hands_back_what_it_found_for_the_gpu_to_measure() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    // The splats are 1 apart, but for splat 10, moved away.
    let distance = Event {
        id: "distance".into(),
        value: Value::Number(1.5),
        done: true,
        held: egui::Modifiers::NONE,
    };
    plugin
        .update("isolated", &distance, &document())
        .expect("it takes the distance");
    let mut app = App::new(plugin, "Isolated Splats");
    app.doc.edit_splats(&[10]).splats.positions[10] = [10.0, 100.0, 0.0];
    let mut harness = harness(app);
    harness.run();
    harness.get_by_label("Find Isolated").click();
    harness.run();
    harness.get_by_label("Looking...");

    let app = harness.state_mut();
    let job = take_job(&mut app.actions).expect("a job asked for");
    assert_eq!(job.name, "Find Isolated Splats");
    let handle = job.handle.clone();
    // The panel asked to hear its end: the frame hook asks for it.
    let asked = app.hook_asked();
    let [(ended, Request::JobEnded(_))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    let Ok(mut output) = run_job(job, None) else {
        panic!("the job fails");
    };
    assert_eq!(handle.fraction(), 1.0);
    assert_eq!(output.message, "1 isolated splats found");
    assert!(
        output.edit.is_none(),
        "it finds, and leaves the rest to the panel"
    );
    // What it handed back comes with the word that it ended.
    (output.hand_back.take().expect("a result to hand back"))();
    let done = JobOutcome::Done(output.message.clone());
    app.answer_hook(*ended, Answer::Job(done));
    harness.run();

    // Its `answered` asks the GPU how bright every splat is.
    harness.get_by_label("Found 1. Measuring them...");
    let asked = harness.state_mut().hook_asked();
    let [(measure, Request::Values(shader))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    assert!(shader.source.contains("fn value"));
    let mut values = vec![0.2; SPLATS];
    values[10] = 0.75;
    let measured = Answer::Values(Ok(values));
    harness.state_mut().answer_hook(*measure, measured);
    harness.run();
    harness.get_by_label("Found 1.");
    harness.get_by_label("Their brightness");

    // Its buttons name the splat by a mask.
    harness.get_by_label("Select Them").click();
    harness.run();
    let app = harness.state_mut();
    app.apply_edits();
    assert_eq!(app.doc.selected_count(), 1);
    assert!(app.doc.states()[10].is_selected());
    harness.get_by_label("Delete Them").click();
    harness.run();
    let app = harness.state_mut();
    app.apply_edits();
    assert!(app.doc.states()[10].is_deleted());
    assert_eq!(app.doc.state_counts().deleted, 1);

    // Cancelled: nothing handed back, and the panel hears it.
    harness.get_by_label("Find Isolated").click();
    harness.run();
    let app = harness.state_mut();
    take_job(&mut app.actions).expect("a job asked for");
    let asked = app.hook_asked();
    let [(ended, _)] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    app.answer_hook(*ended, Answer::Job(JobOutcome::Cancelled));
    harness.run();
    harness.get_by_label("Cancelled.");
    assert!(harness.query_by_label("Select Them").is_none());

    // Failed: why, and the details.
    harness.get_by_label("Find Isolated").click();
    harness.run();
    let app = harness.state_mut();
    take_job(&mut app.actions).expect("a job asked for");
    let asked = app.hook_asked();
    let [(ended, _)] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    let why = Message::new("The plugin stopped.").with_details("out of memory");
    app.answer_hook(*ended, Answer::Job(JobOutcome::Failed(why)));
    harness.run();
    harness.get_by_label("Failed: The plugin stopped.\nout of memory");
}

#[test]
fn a_panel_asks_the_gpu_and_hears_its_answers() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Brightness"));
    harness.run();
    harness.get_by_label("Count").click();
    harness.run();
    // Asked for by the frame hook, after the panel's `update` returned.
    let asked = harness.state_mut().hook_asked();
    let [(count, Request::Hits(filter))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    assert_eq!(filter.params[0][0], 0.5, "the filter's threshold");
    harness.get_by_label("Working on it...");
    // Splats 1, 2 and 33 kept.
    let mask = vec![0b110, 0b10];
    harness.state_mut().answer_hook(*count, Answer::Hits(mask));
    harness.run();
    harness.get_by_label("3 splats brighter than grey");

    harness.get_by_label("Measure").click();
    harness.run();
    let asked = harness.state_mut().hook_asked();
    let [(measure, Request::Values(shader))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    assert!(shader.source.contains("fn value"));
    // An answer to the earlier request again is no longer waited for.
    harness
        .state_mut()
        .answer_hook(*count, Answer::Hits(vec![1]));
    let values = vec![0.2, f32::NAN, 0.8, 0.5];
    harness
        .state_mut()
        .answer_hook(*measure, Answer::Values(Ok(values)));
    harness.run();
    harness.get_by_label("Brightness 0.20 to 0.80, median 0.50");

    // A shader that doesn't compile: the panel hears why.
    harness.get_by_label("Measure").click();
    harness.run();
    let asked = harness.state_mut().hook_asked();
    let [(measure, _)] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    let failed = Answer::Values(Err("line 2: unknown function".into()));
    harness.state_mut().answer_hook(*measure, failed);
    harness.run();
    let status = harness.state().actions.iter().find_map(|a| match a {
        ToolAction::Say(s) => Some(s.as_str()),
        _ => None,
    });
    assert_eq!(status, Some("Brightness: line 2: unknown function"));
}

/// What the Brightness panel's sliders and its Keep button ask for: the
/// selection made again with one key, by an edit and by a GPU filter, and
/// with another once it's kept.
#[test]
fn a_panels_sliders_replace_their_last_selection() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Brightness"));
    harness.run();
    harness.get_by_label("Measure").click();
    harness.run();
    let asked = harness.state_mut().hook_asked();
    let values = (0..SPLATS).map(|i| i as f32).rev().collect();
    let answer = Answer::Values(Ok(values));
    harness.state_mut().answer_hook(asked[0].0, answer);
    harness.run();
    harness.state_mut().actions.clear();

    // Drags the slider to its middle, over two frames.
    let drag = |harness: &mut Harness<'_, App>, slider: usize| {
        let role = gw_plugin_api::egui::accesskit::Role::Slider;
        let rect = harness.get_all_by_role(role).nth(slider).unwrap().rect();
        harness.drag_at(rect.left_center() + egui::vec2(20.0, 0.0));
        harness.run();
        harness.hover_at(rect.center());
        harness.run();
        harness.drop_at(rect.center());
        harness.run();
        std::mem::take(&mut harness.state_mut().actions)
    };
    let replaced = |actions: Vec<ToolAction>| -> Vec<(StepKey, Named)> {
        let replaced = |a| match a {
            ToolAction::ReplaceEdit { key, named } => Some((key, named)),
            ToolAction::Edit(named) => panic!("a step of its own: {named:?}"),
            _ => None,
        };
        actions.into_iter().filter_map(replaced).collect()
    };
    let made = replaced(drag(&mut harness, 1));
    assert!(made.len() > 1, "at every move: {made:?}");
    let key = made[0].0;
    assert!(made.iter().all(|(k, _)| *k == key));
    let (_, last) = made.last().unwrap();
    assert_eq!(last.name, "Select by Brightness");
    let doc = &mut harness.state_mut().doc;
    make(last.clone(), doc);
    // The last splats are the darkest measured.
    let last = SPLATS - 1;
    assert!(doc.is_selected(last) && !doc.is_selected(1));

    // The filter, once it's let go: the same operation. (A step replaces the
    // one before in what the app is asked, so the drag's last is left.)
    let filters = |actions: Vec<ToolAction>| -> Vec<(bool, Option<StepKey>)> {
        let steps = actions.iter().filter_map(|a| match a {
            ToolAction::Select(step) => Some((step.finish, step.amend)),
            _ => None,
        });
        steps.collect()
    };
    assert_eq!(filters(drag(&mut harness, 0)), [(true, Some(key))]);

    harness.get_by_label("Keep").click();
    harness.run();
    let next = filters(drag(&mut harness, 0));
    assert!(matches!(next[..], [(true, Some(k))] if k != key));
}

/// Runs what a finished job hands back, as the app does once its edit is
/// made, then the plugin's frame hook, which does its GPU work: what that
/// asks of the app.
fn hand_back(output: &mut JobOutput, registry: &mut Registry, doc: &Document) -> Vec<ToolAction> {
    let hand_back = output.hand_back.take().expect("GPU work to do");
    hand_back();
    let mut actions = Vec::new();
    with_context(doc, &mut actions, |mut ctx| {
        frame_hooks_alone(registry, &mut ctx)
    });
    actions
}

#[test]
fn a_job_can_be_cancelled_and_ask_for_gpu_work_after_its_edit() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    let mut job = |label: &str, doc: &Document| {
        let mut actions = run_in_app(&mut registry, label, doc).expect("it runs");
        take_job(&mut actions).expect("a job asked for")
    };

    // It never checks: the host stops it (not on wcmp, where nothing can).
    #[cfg(not(wcmp))]
    {
        let endless = run_job(job("Endless Job", &doc), Some(Duration::from_millis(200)));
        assert_eq!(endless.err(), Some(JobError::Cancelled));
    }

    // Its edit, then its GPU work in the order asked, then its status.
    let Ok(mut output) = run_job(job("GPU Job", &doc), None) else {
        panic!("the job fails");
    };
    assert_eq!(output.message, "GPU work asked for");
    let warning = output.warning.take().expect("a warning");
    assert_eq!(warning.text, "Splat 4 was left out.");
    assert_eq!(warning.details.as_deref(), Some("Only splat 3 goes."));
    make_output(&mut output, &mut doc);
    assert!(doc.states()[3].is_deleted());
    let actions = hand_back(&mut output, &mut registry, &doc);
    let [
        ToolAction::SetSplatColors {
            colors: Some(colors),
            ..
        },
        ToolAction::Select(_),
    ] = &actions[..]
    else {
        panic!("colors, then a selection, not {} actions", actions.len());
    };
    assert!(colors.source.contains("splat_opacity"));
    assert_eq!(
        filter_selection(&actions),
        Some((0.5, "Select Brighter than Grey"))
    );

    // Only the jobs' own instances stopped.
    let doc = document();
    let actions = run_in_app(&mut registry, "Select Splat 1", &doc).unwrap();
    assert!(actions.iter().any(|a| matches!(a, ToolAction::Edit(_))));
}

#[test]
fn a_job_finds_the_brightest_tenth_and_leaves_the_comparison_to_the_gpu() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    // Splats 1, 11, 21, … white: a tenth of the selectable ones (splat 0
    // is hidden).
    let mut doc = document();
    for (i, dc) in doc
        .edit_splats(Touch::All)
        .splats
        .sh_dc
        .iter_mut()
        .enumerate()
    {
        *dc = [if i % 10 == 1 { 1.8 } else { 0.0 }; 3];
    }
    let mut actions = run_in_app(&mut registry, "Select Brightest 10%", &doc).expect("it runs");
    let job = take_job(&mut actions).expect("a job asked for");
    assert_eq!(job.name, "Select Brightest 10%");
    let Ok(mut output) = run_job(job, None) else {
        panic!("the job fails");
    };
    assert!(output.edit.is_none(), "no edit");
    let actions = hand_back(&mut output, &mut registry, &doc);
    // Halfway between grey (0.5) and white (1).
    let (threshold, label) = filter_selection(&actions).expect("a selection by filter");
    assert!((threshold - 0.75).abs() < 1e-5, "{threshold}");
    assert_eq!(label, "Select Brightest 10%");
    assert_eq!(output.message, "Brighter than 0.750");
}

#[test]
fn a_menu_items_gpu_work_is_asked_for_and_answered_through_the_frame_hook() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let label = "Count Brighter than Grey";
    let mut actions = run_in_app(&mut registry, label, &doc).expect("it runs");
    let asked: Vec<_> = (actions.iter())
        .filter_map(|a| match a {
            ToolAction::Ask {
                asker: Asker::Hook(0),
                id,
                request: Request::Hits(filter),
            } => Some((*id, filter.params[0][0])),
            _ => None,
        })
        .collect();
    let [(count, 0.5)] = asked[..] else {
        panic!("asked for {asked:?}");
    };
    actions.clear();
    // Splats 1, 2 and 33.
    with_context(&doc, &mut actions, |mut ctx| {
        ctx.set_asker(Some(Asker::Hook(0)));
        let hook = &mut registry.frame_hooks_mut()[0];
        hook.answered(count, Answer::Hits(vec![0b110, 0b10]), &mut ctx);
    });
    // The frame that sends its call, and the next, which does its answer.
    for _ in 0..2 {
        with_context(&doc, &mut actions, |mut ctx| {
            frame_hooks_alone(&mut registry, &mut ctx)
        });
    }
    let status = actions.iter().find_map(|a| match a {
        ToolAction::Say(s) => Some(s.as_str()),
        _ => None,
    });
    assert_eq!(status, Some("3 splats brighter than grey"));
}

#[test]
fn jobs_and_edits_are_only_asked_for_from_menu_items_events_and_jobs() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let widgets = plugin.view("views", &document()).unwrap();
    // After the count: the refusals, as texts.
    let texts: Vec<&str> = (widgets.iter())
        .filter(|w| matches!(w.kind, WidgetKind::Text))
        .map(|w| w.label.as_str())
        .collect();
    assert_eq!(
        texts[1..],
        [
            "jobs can only be started from `run-menu-item`, `update`, a command's `run-action`, `on-event`, `answered` and a tool's \
             `input`, `picked`, `gizmo-moved`, `command`, `set-option` or `deactivate`",
            "edits can only be made during `run-menu-item`, `update`, a command's `run-action`, `on-event`, `answered`, a tool's \
             `input`, `picked`, `gizmo-moved`, `command`, `set-option` or `deactivate`, \
             `hits`, `run-job` and `commands.run`",
            "no answer to request 12345 in this call",
            "results can only be handed back during `run-job`",
            "a warning can only be given during `run-job` or `commands.run`",
        ]
    );
}
