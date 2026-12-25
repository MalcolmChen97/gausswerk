//! Keys and events between plugins and the shell: the keys tools claim, the
//! instructions listing them, the options bar's notices, the events plugins
//! hear.

use super::*;
use crate::app::viewport_area::EDGE_MARGIN;

/// A tool that takes Delete for itself before the app's shortcuts
/// (`Tool::claim_keys`), and counts the presses; with `listed` false, it
/// doesn't say so in its `keys`.
struct DeleteTaker {
    presses: std::rc::Rc<std::cell::Cell<u32>>,
    listed: bool,
}

impl gw_plugin_api::Tool for DeleteTaker {
    fn about(&self) -> gw_plugin_api::ToolAbout<'_> {
        gw_plugin_api::ToolAbout::new("delete-taker", "Delete Taker")
    }

    fn keys(&self) -> Vec<gw_plugin_api::ToolKey> {
        let delete = gw_plugin_api::ToolKey::new(Key::Delete, "count").claimed();
        if self.listed {
            vec![delete]
        } else {
            Vec::new()
        }
    }

    fn claim_keys(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
            self.presses.set(self.presses.get() + 1);
        }
    }

    fn update(&mut self, _ctx: &mut gw_plugin_api::ToolContext<'_>) {}
}

/// The keys a tool claims are its own while it's active: Delete doesn't
/// delete the selection then, but does again once another tool is picked.
#[test]
fn a_tools_claimed_keys_win_over_the_apps_shortcuts() {
    let mut harness = or_skip!(harness());
    let presses = std::rc::Rc::new(std::cell::Cell::new(0));
    let app = harness.state_mut();
    app.registry.register_tool(DeleteTaker {
        presses: std::rc::Rc::clone(&presses),
        listed: true,
    });
    let taker = app.registry.tools_mut().len() - 1;
    app.set_tool(Some(taker));
    harness.step();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    let all = selected(&harness);
    assert!(all > 0);
    key(&mut harness, Key::Delete, Modifiers::NONE);
    harness.step();
    assert_eq!(presses.get(), 1);
    assert_eq!(doc(&harness).state_counts().deleted, 0);

    harness.state_mut().set_tool(None);
    harness.step();
    key(&mut harness, Key::Delete, Modifiers::NONE);
    harness.step();
    assert_eq!(presses.get(), 1);
    assert_eq!(doc(&harness).state_counts().deleted, all);
}

/// A tool whose options bar has a button that hands off to Box Select,
/// with a notice; it records the active tool its context names.
#[derive(Default)]
struct HandOff {
    seen: std::rc::Rc<std::cell::RefCell<Option<String>>>,
}

impl gw_plugin_api::Tool for HandOff {
    fn about(&self) -> gw_plugin_api::ToolAbout<'_> {
        gw_plugin_api::ToolAbout::new("hand-off", "Hand Off")
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, ctx: &mut gw_plugin_api::EditorContext<'_>) {
        *self.seen.borrow_mut() = ctx.active_tool().map(str::to_owned);
        if ui.button("Hand off").clicked() {
            ctx.notify(gw_plugin_api::Notice::Info, "Handed off");
            ctx.set_tool(Some("gausswerk.select/box-select"));
        }
    }

    fn update(&mut self, _ctx: &mut gw_plugin_api::ToolContext<'_>) {}
}

/// A button in a tool's options bar can act through its context: here it
/// shows a notice and picks another tool by id, at the end of the frame.
#[test]
fn the_options_bar_can_notify_and_pick_another_tool() {
    let mut harness = or_skip!(harness());
    let tool = HandOff::default();
    let seen = std::rc::Rc::clone(&tool.seen);
    let app = harness.state_mut();
    app.registry.register_tool(tool);
    let hand_off = app.registry.tools_mut().len() - 1;
    app.set_tool(Some(hand_off));
    harness.step();
    assert_eq!(seen.borrow().as_deref(), Some("hand-off"));
    harness.get_by_label("Hand off").click();
    harness.step();
    harness.step();
    let app = harness.state_mut();
    let box_select = app
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.about().name == "Box Select");
    assert_eq!(app.tool.active, box_select);
    assert_eq!(app.toasts.status, "Handed off");
    assert!(app.toasts.texts().contains(&"Handed off"));
}

/// A frame hook recording the events it's told of.
#[derive(Default)]
struct Listener {
    heard: std::rc::Rc<std::cell::RefCell<Vec<gw_plugin_api::AppEvent>>>,
}

impl gw_plugin_api::FrameHook for Listener {
    fn frame(&mut self, _ui: &egui::Context, _ctx: &mut gw_plugin_api::EditorContext<'_>) {}

    fn on_events(&mut self, events: &[gw_plugin_api::AppEvent]) {
        self.heard.borrow_mut().extend_from_slice(events);
    }
}

/// A frame hook hears what happened: an edit, its undo and redo by name, a
/// tool picked, the scene closed and another opened.
#[test]
fn frame_hooks_hear_what_happens() {
    use gw_plugin_api::AppEvent;
    let mut harness = or_skip!(harness());
    let listener = Listener::default();
    let heard = std::rc::Rc::clone(&listener.heard);
    harness.state_mut().registry.register_frame_hook(listener);
    harness.step();
    heard.borrow_mut().clear();

    key(&mut harness, Key::A, Modifiers::COMMAND);
    let name = harness
        .state_mut()
        .session
        .history()
        .undo_name()
        .expect("Select All is an edit")
        .to_owned();
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    pick_tool(&mut harness, "Lattice");
    harness.state_mut().clear_scene();
    harness.step();
    harness
        .state_mut()
        .set_document("grid.ply".into(), Document::new(grid_cloud(), "grid"));
    harness.step();
    harness.step();

    let heard = heard.borrow();
    let edits: Vec<&AppEvent> = heard
        .iter()
        .filter(|e| e.changes_document() || e.replaces_document())
        .collect();
    assert_eq!(
        edits,
        [
            &AppEvent::Edited { name: name.clone() },
            &AppEvent::Undone { name: name.clone() },
            &AppEvent::Redone { name },
            &AppEvent::Closed,
            &AppEvent::Opened {
                name: "grid.ply".into()
            },
        ]
    );
    assert!(heard.contains(&AppEvent::ToolChanged {
        tool: Some("gausswerk.lattice/lattice".into())
    }));
}

/// A frame hook that answers each edit it hears of with one that joins it.
struct Answerer {
    heard: std::rc::Rc<std::cell::Cell<usize>>,
    answered: usize,
}

impl gw_plugin_api::FrameHook for Answerer {
    fn frame(&mut self, _ui: &egui::Context, ctx: &mut gw_plugin_api::EditorContext<'_>) {
        if self.answered == self.heard.get() {
            return;
        }
        self.answered = self.heard.get();
        let edit = gw_core::Edit::SetUnits {
            per_meter: Some(self.answered as f32),
        };
        ctx.edit_named(gw_core::Named {
            joins: true,
            ..gw_core::Named::new("Answer", edit, ctx.document())
        });
    }

    fn on_events(&mut self, events: &[gw_plugin_api::AppEvent]) {
        let edited = |e: &&_| matches!(e, gw_plugin_api::AppEvent::Edited { .. });
        let heard = events.iter().filter(edited).count();
        self.heard.set(self.heard.get() + heard);
    }
}

/// An edit that answers another is undone with it, and isn't told as an event,
/// which would have it answered in turn. A toast that offers to undo the
/// step still does.
#[test]
fn an_edit_that_answers_another_is_undone_with_it() {
    use super::super::toasts::{Notice, Offer};
    let mut harness = or_skip!(harness());
    let heard = std::rc::Rc::default();
    let answerer = Answerer {
        heard: std::rc::Rc::clone(&heard),
        answered: 0,
    };
    harness.state_mut().registry.register_frame_hook(answerer);
    harness.step();
    let app = harness.state_mut();
    let steps = app.session.history().done_names().count();
    app.edit("Select All", select_all());
    let revision = app.session.document().unwrap().revision();
    app.toasts.push(Notice::Done, "Selected");
    app.toasts.offer(Offer::Undo(revision));
    for _ in 0..4 {
        harness.step();
    }
    assert_eq!(heard.get(), 1, "the answer isn't heard of");
    let app = harness.state();
    let doc = app.session.document().unwrap();
    assert_eq!(doc.units_per_meter(), Some(1.0));
    assert_eq!(app.session.history().done_names().count(), steps + 1);
    harness.get_by_label("Undo").click();
    harness.step();
    harness.step();
    let doc = harness.state().session.document().unwrap();
    assert_eq!((doc.selected_count(), doc.units_per_meter()), (0, None));
}

fn select_all() -> gw_core::Edit {
    gw_core::Edit::Select {
        splats: gw_core::Splats::All,
        mode: gw_core::SelectionMode::Set,
    }
}

/// A key a tool takes without listing it as claimed in its `keys` stays the
/// app's: Delete still deletes the selection.
#[test]
fn a_key_taken_without_being_listed_stays_the_apps() {
    let mut harness = or_skip!(harness());
    let presses = std::rc::Rc::new(std::cell::Cell::new(0));
    let app = harness.state_mut();
    app.registry.register_tool(DeleteTaker {
        presses: std::rc::Rc::clone(&presses),
        listed: false,
    });
    let taker = app.registry.tools_mut().len() - 1;
    app.set_tool(Some(taker));
    harness.step();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    let all = selected(&harness);
    assert!(all > 0);
    key(&mut harness, Key::Delete, Modifiers::NONE);
    harness.step();
    assert_eq!(doc(&harness).state_counts().deleted, all);
}

/// The instructions in the viewport's lower right corner name the active
/// tool, then give its gestures and keys a row each, the key first and at
/// the top of its row, its keys from its `keys`; the Controls
/// window lists them all. The selection bar and toasts stack at the bottom
/// center.
#[test]
fn the_instructions_and_controls_list_the_tools_keys() {
    let mut harness = or_skip!(harness());
    let app = harness.state_mut();
    let lattice = app
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.about().name == "Lattice")
        .expect("the Lattice tool");
    app.set_tool(Some(lattice));
    harness.step();
    let ctx = harness.ctx.clone();
    let hint = harness.state_mut().instruction(&ctx);
    // Enter and Escape are on its command panel's buttons, not here.
    assert!(
        hint.contains("Drag a point: bend the selection")
            && hint.contains("Ctrl+Z: step back")
            && !hint.contains("Enter")
            && !hint.contains("Esc"),
        "{hint}"
    );
    let heading = harness
        .get_all_by_label("Lattice")
        .last()
        .expect("heading")
        .rect();
    let drag = harness.get_by_label("Drag a point").rect();
    let bend = harness.get_by_label("bend the selection").rect();
    let undo = harness.get_by_label("Ctrl+Z").rect();
    let step_back = harness.get_by_label("step back").rect();
    let f1 = harness.get_by_label("F1").rect();
    // The name first, then a row a key, the key first, in one column, at the
    // top of its row; F1 last.
    assert!(
        heading.bottom() <= drag.top()
            && drag.right() < bend.left()
            && (drag.top() - bend.top()).abs() < 1.0
            && (drag.left() - undo.left()).abs() < 1.0
            && (bend.left() - step_back.left()).abs() < 1.0
            && undo.bottom() <= f1.top(),
        "{heading:?} {drag:?} {bend:?} {undo:?} {step_back:?} {f1:?}"
    );
    // In the lower right corner.
    let instructions = area(&harness, "instructions");
    let view = harness.state().viewport.rect;
    assert!(
        (view.right() - EDGE_MARGIN - instructions.right()).abs() < 1.0
            && (view.bottom() - EDGE_MARGIN - instructions.bottom()).abs() < 1.0,
        "{instructions:?} {view:?}"
    );
    // The selection bar, and above it the toasts. A remark replaces the one
    // before. (With Move: Lattice's command panel would lift them.)
    harness.set_size(egui::vec2(1600.0, 800.0));
    key(&mut harness, Key::W, Modifiers::NONE);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.state_mut().say("One remark");
    harness.state_mut().say("Another remark");
    harness.run_steps(3);
    assert_eq!(harness.state().toasts.texts(), ["Another remark"]);
    // (The object header says it too.)
    let bar = harness
        .get_all_by_label_contains("splats selected")
        .map(|node| node.rect())
        .max_by(|a, b| a.bottom().total_cmp(&b.bottom()))
        .unwrap();
    let toast = harness.get_by_label("Another remark").rect();
    let view = harness.state().viewport.rect;
    let toasts = area(&harness, "toasts");
    let bar_area = area(&harness, "selection_bar");
    // On the bottom edge, centered, the toast lined up above it.
    assert!(
        (view.bottom() - EDGE_MARGIN - bar_area.bottom()).abs() < 1.0
            && (bar_area.center().x - view.center().x).abs() < 1.0
            && toast.bottom() <= bar.top()
            && (toasts.center().x - bar_area.center().x).abs() < 1.0,
        "{bar_area:?} {toasts:?} {view:?}"
    );
    shot(&mut harness, "instruction_line");
    key(&mut harness, Key::T, Modifiers::NONE);
    harness.state_mut().windows.controls = true;
    harness.run_steps(3);
    harness.get_by_label("Lattice (the active tool)");
    harness.get_by_label("Step back");
    // Centered, with room around it.
    let ctx = harness.ctx.clone();
    let centered = |harness: &Harness<'_, GausswerkApp>| {
        let screen = ctx.content_rect();
        let id = harness.state().controls_window_id();
        let window = ctx
            .memory(|m| m.area_rect(id))
            .expect("the Controls window");
        assert!(
            screen.shrink(40.0).contains_rect(window)
                && (window.center() - screen.center()).length() < 2.0,
            "{window:?} in {screen:?}"
        );
    };
    centered(&harness);
    shot(&mut harness, "controls");
    // Opened again, centered on the screen as it is now; side by side on a
    // wide one.
    harness.set_size(egui::vec2(1500.0, 900.0));
    harness.state_mut().windows.controls = false;
    harness.step();
    harness.state_mut().windows.controls = true;
    harness.run_steps(3);
    centered(&harness);
    shot(&mut harness, "controls_wide");
}

/// While a job runs, the instructions say editing is paused, and a key that
/// would change the scene (Select All, Undo) makes them flash, changing
/// nothing.
#[test]
fn the_instructions_flash_at_an_edit_while_a_job_runs() {
    let mut harness = or_skip!(harness());
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let waits = std::sync::Arc::clone(&gate);
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::RunJob(Job {
            name: "Test Job".into(),
            handle: JobHandle::default(),
            work: Box::new(move |_: &gw_plugin_api::Progress| {
                waits.wait();
                Ok(JobOutput::default())
            }),
        }));
    harness.run_steps(2);
    let paused = "Editing is paused while Test Job runs.";
    harness.get_by_label(paused);
    assert!(harness.state().viewport.flash_since.is_none());
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    assert!(harness.state().viewport.flash_since.is_some());
    assert_eq!(selected(&harness), 0);
    shot(&mut harness, "instructions_flash");
    harness.state_mut().viewport.flash_since = None;
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(harness.state().viewport.flash_since.is_some());
    gate.wait();
    finish_job(&mut harness);
    harness.run_steps(2);
    assert!(harness.query_by_label(paused).is_none());
}
