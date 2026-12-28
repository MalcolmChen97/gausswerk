//! Sandboxed plugins' commands in the app, on the example's
//! (`plugins/wasm-example`): shown as the built-in ones are, and run by
//! recipes.

use super::recipes::{finish_recipe, start};
use super::sandboxed_plugins::register_wasm_example;
use super::*;

/// The app draws a command's parameters, keeps them between sessions, and
/// its button runs it in the background, as one undo step.
#[test]
fn a_sandboxed_command_has_a_panel_that_runs_it_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    let mut harness = or_skip!(harness_with(grid_cloud()));
    register_wasm_example(harness.state_mut(), component);
    harness.state_mut().show_panel("gausswerk.example/scatter");
    harness.run_steps(3);
    for label in ["Center", "Radius", "Splats", "Color", "Fill"] {
        assert!(
            harness.query_all_by_label(label).next().is_some(),
            "{label}"
        );
    }
    assert!(
        harness.query_by_label("Thickness").is_none(),
        "shown for a shell alone"
    );
    shot(&mut harness, "sandboxed_command");

    let before = doc(&harness).splats().len();
    harness.get_by_label("Scatter Splats Enter").click();
    harness.run_steps(2);
    finish_job(&mut harness);
    harness.step();
    assert_eq!(doc(&harness).splats().len(), before + 1000);
    let undo = |harness: &Harness<'_, GausswerkApp>| {
        let history = harness.state().session.history();
        history.undo_name().map(str::to_owned)
    };
    assert_eq!(undo(&harness).as_deref(), Some("Scatter Splats"));
    harness.state_mut().undo();
    assert_eq!(undo(&harness), None);

    // One in a menu runs with its defaults.
    harness.state_mut().run_menu_item("Thin Out");
    harness.step();
    finish_job(&mut harness);
    harness.step();
    assert_eq!(undo(&harness).as_deref(), Some("Thin Out"));
}

/// A recipe names a sandboxed plugin's command by its id, its values checked
/// as a built-in one's.
#[test]
fn a_recipe_runs_sandboxed_commands_in_the_app() {
    let Some(component) = wasm_example() else {
        return;
    };
    let mut harness = or_skip!(harness_with(grid_cloud()));
    let before = doc(&harness).splats().len();
    register_wasm_example(harness.state_mut(), component);
    start(
        &mut harness,
        r#"{"recipe": 1, "steps": [
            {"command": "gausswerk.example/scatter", "with": {"count": 200, "seed": 3}},
            {"command": "gausswerk.edit-menu/select-all"},
            {"command": "gausswerk.example/thin-out", "with": {"share": 100}}
        ]}"#,
    );
    finish_recipe(&mut harness);
    // The new layer is the active one, which Select All is about.
    let deleted = |s: &gw_core::SplatState| s.is_deleted();
    let states = doc(&harness).states();
    assert_eq!(states.len(), before + 200);
    assert!(!states[..before].iter().any(deleted));
    assert!(states[before..].iter().all(deleted));

    start(
        &mut harness,
        r#"{"recipe": 1, "steps": [
            {"command": "gausswerk.example/scatter", "with": {"count": 0}}
        ]}"#,
    );
    harness.step();
    let app = harness.state();
    let (_, said) = app.toasts.messages().last().expect("it says why");
    let why = said.details.as_deref().unwrap_or_default();
    assert!(why.contains("count"), "{why}");
}
