//! Recipes run from the File menu.

use gw_core::progress::Progress;
use gw_plugin_api::{Recipe, StepDone};

use super::*;

/// The three commands with settings, an edit and jobs among them.
const RECIPE: &str = r#"{"recipe": 1, "steps": [
    {"command": "gausswerk.attributes/select-by-attributes",
     "with": {"center": [0, 0, 0], "rules": [{"attribute": "distance", "max": 6}]}},
    {"command": "gausswerk.decimate/decimate", "with": {"percent": 50, "refine": false}},
    {"command": "gausswerk.edit-menu/hide-selected"}
]}"#;

/// Splats of several sizes and colors in a block.
fn block() -> SplatCloud {
    let mut cloud = SplatCloud::with_capacity(1000, 0);
    for i in 0..1000 {
        let [x, y, z] = [i % 10, i / 10 % 10, i / 100].map(|v| v as f32);
        cloud.positions.push([x, y, z]);
        cloud.scales.push([-1.0 + 0.05 * (i % 7) as f32; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(1.0);
        cloud.sh_dc.push([x * 0.1, y * 0.1, z * 0.1]);
    }
    cloud
}

/// Opens `text` as Run Recipe does, once its file is read.
pub(super) fn start(harness: &mut Harness<'_, GausswerkApp>, text: &str) {
    harness.state_mut().apply_loaded(Loaded {
        name: "recipe.json".into(),
        path: None,
        content: Content::Recipe(text.into()),
        mode: LoadMode::Recipe,
    });
}

/// Steps until the recipe has ended.
pub(super) fn finish_recipe(harness: &mut Harness<'_, GausswerkApp>) {
    while harness.state().recipe.is_some() {
        finish_job(harness);
    }
}

/// A recipe makes of a scene in the app what it makes of it in `gwcli`,
/// which runs it by [`gw_plugin_api::ReadyStep::run_on`].
#[test]
fn a_recipe_does_in_the_app_what_it_does_without() {
    let mut harness = or_skip!(harness_with(block()));
    let steps = Recipe::from_json(RECIPE)
        .and_then(|recipe| recipe.ready(harness.state().registry.commands()))
        .expect("the recipe fits the commands");
    let mut alone = Document::new(block(), "test");
    alone.set_up_axis(doc(&harness).up_axis());
    for step in &steps {
        let done = step.run_on(&mut alone, &Progress::default());
        assert!(matches!(done, Ok(StepDone::Ran { .. })), "{done:?}");
    }

    start(&mut harness, RECIPE);
    finish_recipe(&mut harness);
    let here = doc(&harness);
    assert_eq!(here.states(), alone.states());
    assert_eq!(here.layer_of(), alone.layer_of());
    assert_eq!(here.splats(), alone.splats());
    let hidden = here.states().iter().filter(|s| s.is_hidden()).count();
    assert!(
        hidden > 0 && hidden < here.states().len(),
        "{hidden} hidden"
    );

    // Each command is an undo step.
    let undo = |h: &Harness<'_, GausswerkApp>| {
        let history = h.state().session.history();
        history.undo_name().map(str::to_owned)
    };
    for name in ["Hide", "Decimate", "Select by Attributes"] {
        assert_eq!(undo(&harness).as_deref(), Some(name));
        harness.state_mut().undo();
    }
    assert_eq!(undo(&harness), None);
}

/// A mistake in a later step is found before the first runs.
#[test]
fn a_recipe_with_a_mistake_changes_nothing() {
    let mut harness = or_skip!(harness_with(block()));
    start(
        &mut harness,
        r#"{"recipe": 1, "steps": [{"command": "gausswerk.edit-menu/select-all"},
                      {"command": "gausswerk.decimate/decimate", "with": {"percent": 500}}]}"#,
    );
    harness.step();
    let app = harness.state();
    assert!(app.recipe.is_none());
    assert!(doc(&harness).selected_indices().is_empty());
    let (_, said) = app.toasts.messages().last().expect("it says why");
    assert_eq!(said.text, "Couldn't run recipe.json.");
    let why = said.details.as_deref().unwrap_or_default();
    assert!(why.contains("percent"), "{why}");
}
