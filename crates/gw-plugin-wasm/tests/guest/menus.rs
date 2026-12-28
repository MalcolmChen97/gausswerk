//! Menu items: their edits through undo and the frame hook, and a UI that
//! doesn't wait for a plugin that runs long.

use gw_plugin_api::{MenuAbout, MenuItem};

use super::*;

#[test]
fn the_plugins_menu_items_edit_through_undo() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let info = registry.plugins().next().unwrap();
    assert_eq!(info.name, "WebAssembly Example");
    assert!(info.menu_items.contains(&"Select Faint Splats"));

    let mut doc = document();
    let actions = run_in_app(&mut registry, "Select Faint Splats", &doc).unwrap();
    let named = actions
        .into_iter()
        .find_map(|a| match a {
            ToolAction::Edit(named) => Some(named),
            _ => None,
        })
        .expect("an edit");
    let mut history = make(named, &mut doc);
    assert_eq!(doc.selected_count(), SPLATS / 3 - 1);
    history.undo(&mut doc);
    assert_eq!(doc.selected_count(), 0);
}

#[test]
fn a_plugin_that_crashes_is_switched_off() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    assert!(run_in_app(&mut registry, "Select Splat 1", &doc).is_some());
    let actions = run_in_app(&mut registry, "Panic", &doc).unwrap();
    assert!(matches!(&actions[..], [ToolAction::Say(s)] if s.contains("stopped")));
    assert!(
        run_in_app(&mut registry, "Select Splat 1", &doc).is_none(),
        "greyed out"
    );
}

/// A menu item's answer is done by the plugin's frame hook, not by the
/// item: it waits for the hook, and in it while edits can't be made.
#[test]
fn a_menu_items_edits_wait_for_the_frame_hook_and_for_edits_to_be_allowed() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let mut actions = Vec::new();
    let item = registry
        .menu_items_mut()
        .iter_mut()
        .find(|m| m.about().name == "Select Faint Splats")
        .unwrap();
    with_context(&doc, &mut actions, |mut ctx| item.run(&mut ctx));
    assert!(actions.is_empty(), "nothing done by the item itself");
    // The frame ends, and its call is sent.
    with_context(&doc, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    assert!(actions.is_empty(), "its answer comes later");

    let busy = Busy {
        job: Some("Something".into()),
        ..Busy::default()
    };
    with_busy_context(&doc, busy, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    assert!(actions.is_empty(), "kept while a job runs");

    with_context(&doc, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    let edits = |actions: &[ToolAction]| {
        let edit = |a: &&ToolAction| matches!(a, ToolAction::Edit(_));
        actions.iter().filter(edit).count()
    };
    assert_eq!(edits(&actions), 1);
    actions.clear();
    with_context(&doc, &mut actions, |mut ctx| {
        frame_hooks_alone(&mut registry, &mut ctx)
    });
    assert!(actions.is_empty(), "done once");
}

/// The menu item `label` of the plugin in `registry`.
pub(super) fn menu_item<'r>(
    registry: &'r mut Registry,
    label: &str,
) -> &'r mut Box<dyn gw_plugin_api::MenuItem> {
    let items = registry.menu_items_mut().iter_mut();
    items.into_iter().find(|m| m.about().name == label).unwrap()
}

/// A call runs on the plugin's thread: the UI goes on while it runs, even
/// one that never returns, until the time limit stops it. What shows the
/// UI didn't wait is the order of things, not how long a frame took: the
/// frames after the call are made while it still runs.
#[test]
#[cfg_attr(wcmp, ignore = "calls run on the UI thread on wcmp")]
fn the_ui_doesnt_wait_for_a_plugin_that_runs_long() {
    // Far longer than the few frames made while the call runs. The limit
    // is counted in the plugin clock's ticks, a thread a busy machine
    // slows as much as the frames, and only the test's end waits for it.
    let limits = Limits {
        time: Duration::from_secs(3),
        ..limits()
    };
    let Some(plugin) = load_tests(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let mut actions = Vec::new();
    let ui = egui::Context::default();
    let started = Instant::now();
    with_context(&doc, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Loop Forever").run(&mut ctx);
        for hook in registry.frame_hooks_mut() {
            hook.frame(&ui, &mut ctx);
            hook.after_frame(&ui, Some(&doc));
        }
    });
    // The frame is over, its call sent, and the plugin still runs it: the
    // next frame hears nothing. A call made meanwhile waits behind it.
    with_context(&doc, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Splat 1").run(&mut ctx);
        frame_hooks(&mut registry, &ui, &mut ctx);
    });
    assert!(actions.is_empty());

    // Once stopped, not before its limit: the first is answered with why,
    // the second with the plugin switched off, in order.
    gw_plugin_wasm::wait_for_calls();
    for _ in 0..2 {
        with_context(&doc, &mut actions, |mut ctx| {
            frame_hooks(&mut registry, &ui, &mut ctx)
        });
    }
    let elapsed = started.elapsed();
    assert!(elapsed >= limits.time, "{elapsed:?}");
    let statuses: Vec<_> = actions
        .iter()
        .filter_map(|a| match a {
            ToolAction::Say(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    let [first, second] = statuses[..] else {
        panic!("{statuses:?}");
    };
    assert!(
        first.starts_with("Loop Forever: the plugin stopped"),
        "{first}"
    );
    assert!(first.contains("interrupt"), "{first}");
    assert!(
        second.starts_with("Select Splat 1: the plugin stopped"),
        "{second}"
    );
}

/// The plugin's thread wakes the UI once an answer is there, so the frame
/// that uses it comes without input; the frame hook says which UI.
#[test]
fn an_answer_wakes_the_ui() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let ui = egui::Context::default();
    // A frame, so the context's repaints are counted.
    let frame = |ui: &egui::Context, registry: &mut Registry| {
        let mut actions = Vec::new();
        let mut output = ui.run_ui(egui::RawInput::default(), |_| {
            with_context(&doc, &mut actions, |mut ctx| {
                frame_hooks(registry, ui, &mut ctx)
            });
        });
        // The font atlas, which nothing here draws.
        output.textures_delta.clear();
        actions
    };
    frame(&ui, &mut registry);
    // Asks for one more frame when it first hears of the UI (for answers
    // sent before then).
    assert!(ui.has_requested_repaint());
    // Frames until nothing more is asked (the settings it asks for in its
    // first frame are answered, which wakes it once more).
    for _ in 0..5 {
        frame(&ui, &mut registry);
        wait_for_calls();
        if !ui.has_requested_repaint() {
            break;
        }
    }
    assert!(!ui.has_requested_repaint(), "nothing asked");

    let mut actions = Vec::new();
    with_context(&doc, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Faint Splats").run(&mut ctx)
    });
    // Sent at the end of the frame; nothing else asks for one.
    send_calls(&mut registry, &ui, Some(&doc));
    assert!(ui.has_requested_repaint(), "woken by the answer");
    let actions = frame(&ui, &mut registry);
    assert!(actions.iter().any(|a| matches!(a, ToolAction::Edit(_))));
}

/// An answer made on a document closed since (another file opened) is
/// dropped: its edits would land in another scene.
#[test]
fn an_answer_for_a_closed_document_is_dropped() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let (old, new) = (document(), document());
    let mut actions = Vec::new();
    // Sent at the end of its frame, on the document open then; answered
    // once another one is open.
    with_context(&old, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Faint Splats").run(&mut ctx);
        frame_hooks_alone(&mut registry, &mut ctx);
    });
    for _ in 0..2 {
        with_context(&new, &mut actions, |mut ctx| {
            frame_hooks_alone(&mut registry, &mut ctx)
        });
    }
    assert!(actions.is_empty(), "nothing done");
    // The same on the document it was made on.
    with_context(&new, &mut actions, |mut ctx| {
        menu_item(&mut registry, "Select Faint Splats").run(&mut ctx)
    });
    for _ in 0..2 {
        with_context(&new, &mut actions, |mut ctx| {
            frame_hooks_alone(&mut registry, &mut ctx)
        });
    }
    assert!(actions.iter().any(|a| matches!(a, ToolAction::Edit(_))));
}

/// A view-only item runs while edits can't be made, and what it sets of the
/// view is there at once, for its own check mark and its next run. Its edits
/// are refused.
#[test]
fn a_view_only_item_runs_while_edits_wait() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    registry.register(load_tests(limits()).unwrap());
    let doc = document();
    let looking = Looking {
        busy: Busy {
            job: Some("Something".into()),
            ..Busy::default()
        },
        ..Looking::default()
    };
    let mut view = ViewSettings::default();
    let mut actions = Vec::new();
    // Runs `label` while a job does; its check mark after.
    let mut run = |view: &mut ViewSettings, label: &str| {
        with_view_context(&doc, looking.clone(), view, &mut actions, |mut ctx| {
            let item = menu_item(&mut registry, label);
            assert!(item.enabled(&ctx), "{label}");
            item.run(&mut ctx);
            // The frame that sends its call, and the next, which does its
            // answer.
            for _ in 0..2 {
                frame_hooks_alone(&mut registry, &mut ctx);
            }
            menu_item(&mut registry, label).checked(&ctx)
        })
    };
    assert!(view.grid && !view.rings);
    assert_eq!(run(&mut view, "Show Splat Reach"), Some(true));
    assert!(view.rings && !view.grid);
    assert_eq!(run(&mut view, "Show Splat Reach"), Some(false));
    assert!(view.grid && !view.rings);
    // Whoever turned them on.
    view.rings = true;
    assert_eq!(run(&mut view, "Show Splat Reach"), Some(false));

    run(&mut view, "Edit in Passing");
    let [ToolAction::Say(why)] = &actions[..] else {
        panic!("{} actions", actions.len());
    };
    assert!(why.contains("can't edit"), "{why}");
}

#[test]
fn a_menu_item_can_be_given_another_name() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let help = "For the host's tests: run it to see its name change.";
    assert_eq!(menu_item(&mut registry, "Name Me").about().help, help);
    run_in_app(&mut registry, "Name Me", &document()).expect("it runs");
    menu_item(&mut registry, "Name Me").refresh();
    assert_eq!(menu_item(&mut registry, "Named").about().help, help);
}

/// A menu item of another plugin's, with its name and keys.
struct Keyed(&'static str, egui::KeyboardShortcut);

impl MenuItem for Keyed {
    fn about(&self) -> MenuAbout<'_> {
        MenuAbout {
            shortcut: Some(self.1),
            ..MenuAbout::new("keyed", self.0, Menu::Edit)
        }
    }

    fn run(&mut self, _ctx: &mut EditorContext<'_>) {}
}

#[test]
fn a_menu_item_has_its_keys_group_and_selection_bar_button() {
    use egui::{Key, KeyboardShortcut, Modifiers};
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let about = menu_item(&mut registry, "Show Splat Reach").about();
    let keys = KeyboardShortcut::new(Modifiers::SHIFT, Key::O);
    assert_eq!(about.shortcut, Some(keys));
    assert_eq!((about.alt_shortcuts, about.group), (&[][..], "example"));
    assert_eq!(about.selection_bar, None);
    let bar = menu_item(&mut registry, "Grey Out Selection")
        .about()
        .selection_bar
        .expect("a button");
    assert_eq!(
        (bar.icon, bar.label, bar.order),
        (icons::DROP_HALF, "Grey Out", 1000)
    );

    // Loaded after items with those keys, it goes without, as a command does.
    let mut registry = Registry::default();
    registry.register_menu_item(Keyed("Other O", keys));
    let keys = KeyboardShortcut::new(Modifiers::SHIFT, Key::T);
    registry.register_menu_item(Keyed("Other T", keys));
    registry.register(load(limits()).unwrap());
    let about = menu_item(&mut registry, "Show Splat Reach").about();
    assert_eq!(about.shortcut, None);
    let thin_out = registry.commands().get("gausswerk.example/thin-out");
    assert_eq!(thin_out.unwrap().about().shortcuts, [""; 0]);
}

#[test]
fn a_plugins_items_go_in_a_submenu_of_its_own() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut place = |label: &str| {
        let about = menu_item(&mut registry, label).about();
        (about.menu, about.submenu.map(str::to_owned))
    };
    let by_look = (Menu::Edit, Some("Select by Look".to_owned()));
    assert_eq!(place("Select Faint Splats"), by_look);
    assert_eq!(place("Select Brightest 10%"), by_look);
    assert_eq!(place("Delete Faint Splats"), (Menu::Edit, None));
}
