//! The rails and the command panel: a button per tool and command, tooltips,
//! folding, the selection bar beside the panel, results, failures and
//! settings' defaults.

use super::*;
use crate::app::viewport_area::EDGE_MARGIN;

/// Every tool and command has a button of its own, on two rails at the
/// viewport's left edge: the tools at the top with the options bar beside
/// them, the commands (commands with handles among them) at the bottom with
/// the open command's panel beside them.
#[test]
fn every_tool_and_command_has_a_button_on_its_rail() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1200.0, 900.0));
    harness.run_steps(3);
    let (tools, commands) = (area(&harness, "rail"), area(&harness, "commands rail"));
    let on = |rail: egui::Rect, label: &str| {
        let button = harness.get_by_label(label).rect();
        assert!(
            rail.contains_rect(button),
            "{label}: {button:?} in {rail:?}"
        );
    };
    for label in [
        "Box Select (Q)",
        "Lasso Select (Q)",
        "Move (W)",
        "Crop (C)",
        "Paint (P)",
        "Save View",
        "New Camera Path",
    ] {
        on(tools, label);
    }
    for label in ["Decimate…", "Fill Holes…", "Primitives…", "Level", "Align"] {
        on(commands, label);
    }
    assert!(tools.bottom() < commands.top(), "{tools:?} {commands:?}");
    let options = area(&harness, "tool options");
    assert!(
        options.left() > tools.right() && (options.top() - tools.top()).abs() < 0.5,
        "{options:?} {tools:?}"
    );

    // A tool picked is the filled one; a command opens beside its rail,
    // the tool staying active.
    harness.get_by_label("Lasso Select (Q)").click();
    harness.run_steps(2);
    harness.get_by_label("Decimate…").click();
    harness.run_steps(2);
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Lasso Select")
    );
    let panel = harness.state().viewport.command_panel().expect("the panel");
    assert!(
        panel.left() > commands.right() && (panel.bottom() - commands.bottom()).abs() < 1.0,
        "{panel:?} {commands:?}"
    );
    shot(&mut harness, "two_rails");

    // An action runs: Crop adds a crop volume.
    harness.get_by_label("Crop (C)").click();
    harness.run_steps(2);
    assert!(doc(&harness).layers()[0].crop.is_some());
    // Save View and New Camera Path add a view and a path.
    harness.get_by_label("Save View").click();
    harness.run_steps(2);
    harness.get_by_label("New Camera Path").click();
    harness.run_steps(2);
    assert_eq!(
        (doc(&harness).views().len(), doc(&harness).paths().len()),
        (1, 1)
    );
}

/// An open command's button is as large as the others, hovered or not:
/// the commands rail is placed by its bottom, so a button changing size
/// would move every button above it.
#[test]
fn the_commands_rail_keeps_its_size_with_a_command_open() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1600.0, 1000.0));
    harness.run_steps(3);
    let rail = |h: &Harness<'_, GausswerkApp>| area(h, "commands rail");
    let closed = rail(&harness);
    harness.get_by_label("Decimate…").click();
    harness.run_steps(3);
    assert_eq!(rail(&harness), closed);
    harness
        .get_all_by_label("Decimate…")
        .next()
        .expect("button")
        .hover();
    harness.run_steps(3);
    assert_eq!(rail(&harness), closed);
}

/// A command's reason why it can't run yet stays in its panel, however
/// long: Align's, until three pairs are placed, is longer than the panel
/// is wide.
#[test]
fn a_long_reason_wraps_in_the_command_panel() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1600.0, 1000.0));
    harness.run_steps(3);
    rail_pick(&mut harness, "Align");
    harness.run_steps(2);
    let panel = area(&harness, "command panel");
    let why = harness.get_by_label_contains("Place 3 more pairs").rect();
    assert!(panel.contains_rect(why), "{why:?} in {panel:?}");
    assert!(panel.left() > harness.state().viewport.rail_right);
}

/// The selection bar shares the viewport's bottom edge with the command
/// panel, as near the center as fits right of it; in a window too narrow
/// for that, it's above the panel, lined up with it.
#[test]
fn the_selection_bar_moves_aside_for_the_command_panel() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1400.0, 900.0));
    harness.run_steps(2);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.get_by_label("Decimate…").click();
    harness.run_steps(3);
    let (bar, panel) = (
        area(&harness, "selection_bar"),
        area(&harness, "command panel"),
    );
    let view = harness.state().viewport.rect;
    assert!(
        (bar.bottom() - panel.bottom()).abs() < 1.0
            && bar.left() >= panel.right() + EDGE_MARGIN - 0.5
            && bar.right() <= view.right(),
        "{bar:?} {panel:?} {view:?}"
    );
    harness.set_size(egui::vec2(1000.0, 900.0));
    harness.run_steps(3);
    let (bar, panel) = (
        area(&harness, "selection_bar"),
        area(&harness, "command panel"),
    );
    assert!(
        (bar.bottom() + EDGE_MARGIN - panel.top()).abs() < 1.0
            && (bar.left() - panel.left()).abs() < 1.0,
        "{bar:?} {panel:?}"
    );
}

/// Where the bottom edge is short of room, the selection bar covers the
/// instructions rather than moving away from them: they're only hints.
#[test]
fn the_selection_bar_covers_the_instructions_where_they_meet() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1180.0, 680.0));
    harness.run_steps(2);
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.run_steps(3);
    let (bar, instructions) = (
        area(&harness, "selection_bar"),
        area(&harness, "instructions"),
    );
    let view = harness.state().viewport.rect;
    assert!(
        bar.intersects(instructions)
            && (bar.center().x - view.center().x).abs() < 1.0
            && (view.bottom() - EDGE_MARGIN - bar.bottom()).abs() < 1.0,
        "{bar:?} {instructions:?} {view:?}"
    );
    let top = harness
        .ctx
        .memory(|m| m.areas().top_layer_id(egui::Order::Middle));
    assert_eq!(top.map(|l| l.id), Some(egui::Id::new("selection_bar")));
    shot(&mut harness, "selection_bar_over_instructions");
}

/// A toggle's tooltip is one card, its name above what it does: egui shows
/// each tooltip a widget adds as a card of its own.
#[test]
fn a_toggles_tooltip_is_one_card() {
    let mut harness = or_skip!(harness());
    harness.run_steps(2);
    harness.get_by_label("Grid").hover();
    // Past the tooltip delay.
    for _ in 0..10 {
        harness.step();
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    assert!(
        harness
            .query_by_label_contains("Lines on the ground plane")
            .is_some()
    );
    let cards = harness.ctx.memory(|m| {
        m.areas()
            .visible_layer_ids()
            .iter()
            .filter(|layer| layer.order == egui::Order::Tooltip)
            .count()
    });
    assert_eq!(cards, 1);
}

/// A rail button's tooltip names its group, for users to learn where to
/// look for what.
#[test]
fn a_rail_buttons_tooltip_names_its_role() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.run_steps(2);
    assert!(harness.query_by_label("Clean up").is_none());
    harness.get_by_label("Crop (C)").hover();
    // Past the tooltip delay.
    for _ in 0..10 {
        harness.step();
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    assert!(harness.query_by_label("Clean up").is_some());
    shot(&mut harness, "rail_tooltip");
}

/// In a viewport too short for both rails, the commands rail folds into
/// one button whose flyout holds its buttons; Escape closes the flyout
/// before the open command.
#[test]
fn the_commands_rail_folds_in_a_short_window() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1200.0, 460.0));
    harness.run_steps(4);
    harness.get_by_label("Box Select (Q)");
    assert!(harness.query_by_label("Decimate…").is_none());
    harness.get_by_label(rail::COMMANDS).click();
    harness.run_steps(2);
    shot(&mut harness, "commands_folded");
    harness.get_by_label("Decimate…").click();
    harness.run_steps(2);
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
    assert!(harness.query_by_label("Fill Holes…").is_none());
    harness.get_by_label(rail::COMMANDS).click();
    harness.run_steps(2);
    harness.get_by_label("Fill Holes…");
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    assert!(harness.query_by_label("Fill Holes…").is_none());
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
}

/// The command panel at the viewport's lower left, right of the rail:
/// `Close  Esc` and the verb's button with `Enter`. After a run it folds
/// to its header, which reads the result in place of a toast; unfolded,
/// `Close  Esc`, and Update (all along for a command that keeps no
/// settings, such as Primitives), which replaces the result. It's set up
/// again when its result is no longer the last step. One command is open
/// at a time.
#[test]
fn the_command_panel_shows_the_result_and_update_replaces_it() {
    let mut harness = or_skip!(harness());
    let steps = |harness: &Harness<'_, GausswerkApp>| {
        harness.state().session.history().done_names().count()
    };
    let applied = format!("{} Primitives", gw_plugin_api::icons::CHECK);
    open_panel(&mut harness, "Primitives");
    let panel = harness.state().viewport.command_panel().expect("the panel");
    let view = harness.state().viewport.rect;
    assert!(panel.left() > harness.state().viewport.rail_right);
    assert!((panel.bottom() - (view.bottom() - EDGE_MARGIN)).abs() < 1.0);
    // Nothing to cancel yet: it closes.
    harness.get_by_label("Close Esc");
    assert!(harness.query_by_label("Update Enter").is_none());
    shot(&mut harness, "command_panel_set_up");
    harness.get_by_label("Create Plane Enter").click();
    settle_plugins(&mut harness);
    assert_eq!(doc(&harness).layers().len(), 2);

    // Folded to its header, which says what it made; no toast does. It
    // holds the footer's Close, which says what Escape does.
    let header = harness.get_by_label(&applied).rect();
    assert!(harness.query_by_label("Create Plane Enter").is_none());
    let close = harness.get_by_label("Close Esc").rect();
    assert!(header.contains_rect(close), "{close:?} in {header:?}");
    let toasts = harness.state().toasts.texts().join(" | ");
    assert!(!toasts.contains("Plane"), "{toasts}");
    let before = (
        steps(&harness),
        harness.state().session.history().last_step(),
    );
    shot(&mut harness, "command_applied");

    // Unfolded by a click anywhere else on its header, its arrow at the
    // right end: Close, now in the footer alone, and Update, which replaces
    // the plane: the same number of layers and steps, a new step at the top.
    click_with(
        &mut harness,
        PointerButton::Primary,
        egui::pos2(close.left() - 6.0, header.center().y),
        Modifiers::NONE,
    );
    settle_plugins(&mut harness);
    let header = harness.get_by_label(&applied).rect();
    assert!(harness.get_by_label("Close Esc").rect().top() > header.bottom());
    harness.get_by_label("Update Enter").click();
    settle_plugins(&mut harness);
    assert_eq!(doc(&harness).layers().len(), 2);
    assert_eq!(steps(&harness), before.0);
    assert_ne!(harness.state().session.history().last_step(), before.1);
    harness.get_by_label(&applied);

    // Undone, its result is gone: it's set up again, its settings showing.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    settle_plugins(&mut harness);
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.primitives/primitives")
    );
    assert_eq!(doc(&harness).layers().len(), 1);
    assert!(harness.query_by_label(&applied).is_none());
    harness.get_by_label("Create Plane Enter");

    // Close closes it: nothing had happened. Folded, its header's does.
    harness.get_by_label_contains(" Primitives").click();
    settle_plugins(&mut harness);
    assert!(harness.query_by_label("Create Plane Enter").is_none());
    harness.get_by_label("Close Esc").click();
    harness.run_steps(2);
    assert!(
        !harness
            .state()
            .command_panel
            .is_open("gausswerk.primitives/primitives")
    );

    // Opening another command closes the open one.
    open_panel(&mut harness, "Primitives");
    open_panel(&mut harness, "Decimate");
    assert!(
        !harness
            .state()
            .command_panel
            .is_open("gausswerk.primitives/primitives")
    );
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );

    // Escape closes it (the tool has nothing to cancel), F4 opens it again,
    // and the palette offers it first, then the commands opened last.
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    assert!(
        !harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
    key(&mut harness, Key::F4, Modifiers::NONE);
    harness.run_steps(2);
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
    assert_eq!(
        harness.state().command_panel.recent,
        [
            "gausswerk.decimate/decimate",
            "gausswerk.primitives/primitives"
        ]
    );
    key(&mut harness, Key::K, Modifiers::COMMAND);
    settle_plugins(&mut harness);
    harness.get_by_label("Repeat Decimate");
    harness.get_by_label("Recent");
    shot(&mut harness, "palette_repeat_recent");
    // Escape closes the palette, not the command under it.
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    assert!(!harness.state().palette.is_open());
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.decimate/decimate")
    );
}

/// A command whose run fails once `gate` lets it.
struct Failing {
    gate: std::sync::Arc<std::sync::Barrier>,
}

impl gw_plugin_api::Panel for Failing {
    fn about(&self) -> gw_plugin_api::PanelAbout<'_> {
        gw_plugin_api::PanelAbout {
            kind: gw_plugin_api::PanelKind::Command(gw_plugin_api::Role::More),
            ..gw_plugin_api::PanelAbout::new("failing", "Failing")
        }
    }

    fn action(
        &self,
        _ctx: &gw_plugin_api::EditorContext<'_>,
    ) -> Option<gw_plugin_api::CommandAction> {
        Some(gw_plugin_api::CommandAction::new("Fail"))
    }

    fn run_action(&mut self, ctx: &mut gw_plugin_api::EditorContext<'_>) {
        let gate = std::sync::Arc::clone(&self.gate);
        ctx.run_job("Fail", move |_| {
            gate.wait();
            let why = gw_plugin_api::Message::new("Out of memory. Lower the count.");
            Err(why.with_details("error 0x887a").into())
        });
    }

    fn ui(&mut self, _ui: &mut egui::Ui, _ctx: &mut gw_plugin_api::EditorContext<'_>) {}
}

/// A command that works its result out elsewhere, as a sandboxed plugin's
/// does: where its run is, set by the test.
struct Elsewhere(std::rc::Rc<std::cell::RefCell<gw_plugin_api::RunState>>);

impl gw_plugin_api::Panel for Elsewhere {
    fn about(&self) -> gw_plugin_api::PanelAbout<'_> {
        gw_plugin_api::PanelAbout {
            kind: gw_plugin_api::PanelKind::Command(gw_plugin_api::Role::More),
            ..gw_plugin_api::PanelAbout::new("elsewhere", "Elsewhere")
        }
    }

    fn action(
        &self,
        _ctx: &gw_plugin_api::EditorContext<'_>,
    ) -> Option<gw_plugin_api::CommandAction> {
        Some(gw_plugin_api::CommandAction::new("Try"))
    }

    fn run_action(&mut self, _ctx: &mut gw_plugin_api::EditorContext<'_>) {
        *self.0.borrow_mut() = gw_plugin_api::RunState::Working;
    }

    fn run_state(&self) -> gw_plugin_api::RunState {
        self.0.borrow().clone()
    }

    fn ui(&mut self, _ui: &mut egui::Ui, _ctx: &mut gw_plugin_api::EditorContext<'_>) {}
}

/// A run worked out elsewhere is waited for, however many frames it takes,
/// with its button disabled; failed, its panel says why and its button
/// reads Try again.
#[test]
fn a_run_worked_out_elsewhere_is_waited_for() {
    use egui_kittest::kittest::NodeT as _;
    let mut harness = or_skip!(harness());
    let state = std::rc::Rc::default();
    (harness.state_mut().registry).register_panel(Elsewhere(std::rc::Rc::clone(&state)));
    open_panel(&mut harness, "Elsewhere");
    harness.get_by_label("Try Enter").click();
    harness.run_steps(6);
    assert!(harness.state().command_panel.has_run());
    assert!(
        harness
            .get_by_label("Try Enter")
            .accesskit_node()
            .is_disabled()
    );
    *state.borrow_mut() = gw_plugin_api::RunState::Failed("Nothing to try.".into());
    harness.run_steps(2);
    assert!(!harness.state().command_panel.has_run());
    harness.get_by_label("Nothing to try.");
    harness.get_by_label("Try again Enter");
}

/// A command with handles that works its action out elsewhere, as a
/// sandboxed plugin's does: where its run is, set by the test, and how
/// often it was cancelled.
struct ToolElsewhere {
    state: std::rc::Rc<std::cell::RefCell<gw_plugin_api::RunState>>,
    cancelled: std::rc::Rc<std::cell::Cell<u32>>,
}

impl gw_plugin_api::Tool for ToolElsewhere {
    fn about(&self) -> gw_plugin_api::ToolAbout<'_> {
        gw_plugin_api::ToolAbout::new("tool-elsewhere", "Tool Elsewhere")
    }

    fn action(
        &self,
        _ctx: &gw_plugin_api::EditorContext<'_>,
    ) -> Option<gw_plugin_api::CommandAction> {
        Some(gw_plugin_api::CommandAction::new("Place"))
    }

    fn run_action(&mut self, _ctx: &mut gw_plugin_api::EditorContext<'_>) {
        *self.state.borrow_mut() = gw_plugin_api::RunState::Working;
    }

    fn run_state(&self) -> gw_plugin_api::RunState {
        self.state.borrow().clone()
    }

    fn cancel(&mut self) -> bool {
        self.cancelled.set(self.cancelled.get() + 1);
        true
    }

    fn update(&mut self, _ctx: &mut gw_plugin_api::ToolContext<'_>) {}
}

/// A command with handles stays, its button disabled, while its action is
/// worked out, and stays with why once it failed; made, the tool before
/// comes back, without it being cancelled.
#[test]
fn a_tool_whose_action_is_worked_out_elsewhere_is_left_once_its_made() {
    use egui_kittest::kittest::NodeT as _;
    use gw_plugin_api::RunState;
    let mut harness = or_skip!(harness());
    let state = std::rc::Rc::new(std::cell::RefCell::new(RunState::Made));
    let cancelled = std::rc::Rc::new(std::cell::Cell::new(0));
    let app = harness.state_mut();
    app.registry.register_tool(ToolElsewhere {
        state: std::rc::Rc::clone(&state),
        cancelled: std::rc::Rc::clone(&cancelled),
    });
    let tool = app.registry.tools_mut().len() - 1;
    let before = app.tool.active;
    app.set_tool(Some(tool));
    harness.run_steps(3);
    harness.get_by_label("Place Enter").click();
    harness.run_steps(6);
    assert_eq!(harness.state().tool.active, Some(tool));
    let button = harness.get_by_label("Place Enter");
    assert!(button.accesskit_node().is_disabled());

    *state.borrow_mut() = RunState::Failed("No room there.".into());
    harness.run_steps(2);
    assert_eq!(harness.state().tool.active, Some(tool));
    harness.get_by_label("No room there.");

    harness.get_by_label("Try again Enter").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("No room there.").is_none());
    *state.borrow_mut() = RunState::Made;
    harness.run_steps(2);
    assert!(!harness.state().command_panel.has_command());
    assert_ne!(harness.state().tool.active, Some(tool));
    assert!(before.is_none() || harness.state().tool.active == before);
    assert_eq!(cancelled.get(), 0);
}

/// A command's failed run says so in a red toast, which stays, and in its
/// panel, whose button reads Try again, both with its details a click away;
/// Help → Messages keeps it. Failed
/// once its panel is closed, its toast offers Adjust, which opens it.
#[test]
fn a_failed_run_says_so_in_its_panel_and_a_toast() {
    let mut harness = or_skip!(harness());
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let failing = Failing {
        gate: std::sync::Arc::clone(&gate),
    };
    harness.state_mut().registry.register_panel(failing);
    let said = "Fail failed; nothing was changed. Out of memory. Lower the count.";
    open_panel(&mut harness, "Failing");
    harness.get_by_label("Fail Enter").click();
    harness.run_steps(2);
    gate.wait();
    finish_job(&mut harness);
    harness.run_steps(2);
    assert_eq!(harness.query_all_by_label(said).count(), 2);
    harness.get_by_label("Try again Enter");
    assert!(harness.query_by_label("Adjust").is_none());
    let said = gw_plugin_api::Message::new(said).with_details("error 0x887a");
    let kept = [(gw_plugin_api::Notice::Error, said)];
    assert_eq!(harness.state().toasts.messages(), kept);
    assert_eq!(doc(&harness).layers().len(), 1);
    // The panel is at the viewport's left, the toast in the middle.
    let folds = harness.query_all_by_label("Details");
    let panels = folds.min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
    panels.expect("details in the panel").click();
    harness.run_steps(2);
    harness.get_by_label("error 0x887a");
    harness.get_by_label("Hide details");
    shot(&mut harness, "command_failed");

    // Run again, and another command opened meanwhile: the toast offers
    // Adjust, which opens it again, set up afresh.
    harness.get_by_label("Try again Enter").click();
    harness.run_steps(2);
    open_panel(&mut harness, "Primitives");
    gate.wait();
    finish_job(&mut harness);
    harness.run_steps(2);
    assert!(
        harness
            .state()
            .command_panel
            .is_open("gausswerk.primitives/primitives")
    );
    harness.get_by_label("Adjust").click();
    harness.run_steps(2);
    assert!(harness.state().command_panel.is_open("failing"));
    harness.get_by_label("Fail Enter");
    assert_eq!(harness.state().toasts.messages().len(), 2);

    // Help → Messages lists them.
    harness.state_mut().windows.messages = true;
    harness.run_steps(2);
    harness.get_by_label("Copy messages");
}

/// A command's setting off its default has ↺, which sets it back; one the
/// panel holds to the scene (Decimate's count, to the splats there are) is
/// at its default when it's as close to it as it can be.
#[test]
fn a_command_setting_resets_to_its_default() {
    let mut harness = or_skip!(harness());
    open_panel(&mut harness, "Decimate");
    assert!(harness.query_by_label("Reset Keep").is_none());
    harness.get_by_label("Count").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Count").is_none());
    harness.get_by_label("Reset Keep").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Keep").is_none());
    assert!(harness.query_by_label("Share").is_some(), "back to a share");
}

/// Checkboxes on lines of their own name their ↺ for themselves, so two
/// changed on one panel can be told apart.
#[test]
fn a_command_checkbox_resets_by_its_own_name() {
    let mut harness = or_skip!(harness());
    open_panel(&mut harness, "Mesh from Splats");
    harness.get_by_label("Unlit").click();
    harness.get_by_label("Hide the splats").click();
    harness.run_steps(2);
    harness.get_by_label("Reset Unlit").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Reset Unlit").is_none());
    assert!(harness.query_by_label("Reset Hide the splats").is_some());
}

/// A mesh primitive can't take its splats' default color (Texture): its own
/// default is what it falls back to, so the color has no ↺ for it, and back
/// to splats the choice is still Texture.
#[test]
fn a_mesh_primitive_color_is_at_its_default() {
    let mut harness = or_skip!(harness());
    open_panel(&mut harness, "Primitives");
    harness.get_by_label("Mesh").click();
    settle_plugins(&mut harness);
    assert!(harness.query_by_label("Reset Color").is_none());
    harness.get_by_label("Reset Make").click();
    settle_plugins(&mut harness);
    assert!(harness.query_by_label("Reset Make").is_none());
    assert!(harness.query_by_label("Reset Color").is_none());
}

/// Update runs on the document without the result, and so says what it makes of
/// that: of all the splats that were selected, not of those the last run left.
#[test]
fn update_says_what_it_makes_of_the_original() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.run_steps(2);
    open_panel(&mut harness, "Decimate");
    let keep = |harness: &mut Harness<'_, GausswerkApp>, percent: u32| {
        let registry = &mut harness.state_mut().registry;
        let i = registry
            .panel_with_id("gausswerk.decimate/decimate")
            .unwrap();
        let settings = format!(r#"{{"percent": {percent}, "refine": false}}"#);
        registry.panels_mut()[i].load_settings(&settings);
        harness.state_mut().command_panel.folded = false;
        harness.run_steps(20);
    };
    let line = |to: usize| {
        let [from, to] = [10_000, to].map(gw_plugin_kit::widgets::format_count);
        format!("{from} selected splats → {to}")
    };
    keep(&mut harness, 50);
    harness.get_by_label(&line(5000));
    harness.get_by_label("Decimate Enter").click();
    harness.run_steps(2);
    finish_job(&mut harness);
    assert_eq!(selected(&harness), 5000);

    keep(&mut harness, 25);
    harness.get_by_label("Update Enter").click();
    harness.run_steps(2);
    harness.get_by_label(&line(2500));
    finish_job(&mut harness);
    assert_eq!(selected(&harness), 2500);
    // Kept for the next Update.
    keep(&mut harness, 10);
    harness.get_by_label(&line(2500));
}
