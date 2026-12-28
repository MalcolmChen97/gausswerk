//! Commands (`registrar.add-command`): what the app is told of them, what
//! they make of a document, and what their runs are refused.

use gw_plugin_api::gw_core::progress::Progress;
use gw_plugin_api::{
    CommandInput, CommandPlace, ParamKind, ParamValues, Run, When, command_problems,
    command_values, serde_json,
};

use super::*;

const SCATTER: &str = "gausswerk.example/scatter";
const THIN_OUT: &str = "gausswerk.example/thin-out";

/// The plugin `plugin`, registered.
fn registered(plugin: WasmPlugin) -> Registry {
    let mut registry = Registry::default();
    registry.register(plugin);
    registry
}

/// Runs command `id` on `doc` as a recipe does, with the values the JSON
/// object `given` gives.
fn run(
    registry: &Registry,
    id: &str,
    given: &serde_json::Value,
    doc: &Document,
) -> Result<JobOutput, JobError> {
    let command = registry.commands().get(id).expect("the command");
    let given: ParamValues = given.as_object().cloned().expect("an object");
    let values = command_values(command.as_ref(), &given).expect("values it takes");
    let run = command.run(&CommandInput::new(doc), &values);
    let Ok(Run::Job(work)) = run else {
        panic!("{id} isn't a job");
    };
    elsewhere(move || work(&Progress::default()))
}

fn why(result: Result<JobOutput, JobError>) -> Message {
    match result {
        Err(JobError::Failed(why)) => why,
        Err(other) => panic!("{other:?}"),
        Ok(output) => panic!("it ran: {}", output.message),
    }
}

#[test]
fn the_app_is_told_what_a_command_is_and_takes() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let registry = registered(plugin);
    let scatter = registry.commands().get(SCATTER).expect("it's added");
    let about = scatter.about();
    assert_eq!(about.name, "Scatter Splats");
    assert_eq!(about.place, CommandPlace::Panel(Role::Create));
    assert_eq!((about.icon, about.order), ("sparkle", 1000));
    assert_eq!(about.keywords, ["random", "ball"]);
    assert!(about.details.starts_with("Adds them as a new layer"));
    assert_eq!(command_problems(scatter.as_ref()), [""; 0]);

    let ids: Vec<_> = scatter.params().iter().map(|p| p.id).collect();
    let declared = [
        "center",
        "radius",
        "count",
        "color",
        "fill",
        "thickness",
        "vary",
        "seed",
    ];
    assert_eq!(ids, declared);
    let param = |id| scatter.params().iter().find(|p| p.id == id).unwrap();
    assert!(matches!(
        param("radius").kind,
        ParamKind::Number(range) if range.logarithmic && range.max == 100.0
    ));
    let ParamKind::Choice([_, shell]) = param("fill").kind else {
        panic!("{:?}", param("fill"));
    };
    assert_eq!((shell.name, shell.hint), ("Shell", "Near its surface."));
    let thickness = param("thickness");
    assert_eq!(thickness.when, Some(When::Is("fill", "shell")));
    assert!(matches!(thickness.kind, ParamKind::Number(range) if range.unit == "%"));
    assert!(param("seed").advanced && !param("count").advanced);

    let thin = registry.commands().get(THIN_OUT).expect("it's added");
    let about = thin.about();
    assert_eq!(about.place, CommandPlace::Menu(Menu::Edit, "thin"));
    assert_eq!(about.shortcuts, ["shift+t"]);
    assert_eq!(about.selection_bar.map(|b| b.label), Some("Thin"));
    assert_eq!(command_problems(thin.as_ref()), [""; 0]);
}

#[test]
fn a_command_needs_what_it_said_it_does() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let registry = registered(plugin);
    let mut doc = document();
    let why_not = |id: &str, doc: &Document, layer| {
        let command = registry.commands().get(id).expect("the command");
        let input = CommandInput::new(doc).on_layer(layer);
        command.check(&input, &command.defaults()).why_not
    };
    assert_eq!(why_not(SCATTER, &doc, None), None);
    assert_eq!(why_not(THIN_OUT, &doc, Some(0)), None);
    let missing = Some("Pick a splat layer, or select splats.");
    assert_eq!(why_not(THIN_OUT, &doc, None).as_deref(), missing);
    doc.set_flags(&[1], SplatState::SELECTED, true);
    assert_eq!(why_not(THIN_OUT, &doc, None), None);
}

#[test]
fn a_command_makes_an_edit_with_the_values_given() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let registry = registered(plugin);
    let mut doc = document();
    let given = serde_json::json!({
        "center": [10, 0, 0], "radius": 2, "count": 500, "color": [1, 0, 0],
        "fill": "shell", "thickness": 25, "vary": true, "seed": 7
    });
    let mut output = run(&registry, SCATTER, &given, &doc).expect("it runs");
    assert_eq!(output.message, "500 splats scattered");
    make_output(&mut output, &mut doc);
    assert_eq!(doc.layers().len(), 2);
    let splats = doc.splats();
    assert_eq!(splats.positions.len(), SPLATS + 500);
    for i in SPLATS..SPLATS + 500 {
        let away = Vec3::from(splats.positions[i]).distance(Vec3::new(10.0, 0.0, 0.0));
        assert!((1.499..=2.001).contains(&away), "{away} from the center");
        let [r, g, _] = splats.sh_dc[i];
        assert!(r > 1.7 && g < -1.7, "red");
    }

    // The selection, or else the active layer.
    let mut doc = document();
    doc.set_flags(&[1, 2, 3, 4], SplatState::SELECTED, true);
    let all = serde_json::json!({ "share": 100 });
    let mut output = run(&registry, THIN_OUT, &all, &doc).expect("it runs");
    assert_eq!(output.message, "4 of 4 splats deleted");
    let mut history = make_output(&mut output, &mut doc);
    assert_eq!(doc.state_counts().deleted, 4);
    assert_eq!(history.undo_name(), Some("Thin Out"));
    history.undo(&mut doc);
    assert_eq!(doc.state_counts().deleted, 0);

    let mut doc = document();
    let half = serde_json::json!({});
    let mut output = run(&registry, THIN_OUT, &half, &doc).expect("it runs");
    make_output(&mut output, &mut doc);
    let deleted = doc.state_counts().deleted;
    assert!(
        (SPLATS * 2 / 5..SPLATS * 3 / 5).contains(&deleted),
        "{deleted}"
    );

    // What only the plugin can tell stops it, saying why.
    let none = serde_json::json!({ "share": 0 });
    let nothing = why(run(&registry, THIN_OUT, &none, &doc));
    assert_eq!(nothing.text, "There's nothing to delete.");
}

#[test]
fn a_commands_run_has_the_document_and_nothing_of_the_app() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let registry = registered(plugin);
    let mut cloud = document().splats().clone();
    cloud.set_sh_rest_count(9);
    let doc = Document::new(cloud, "test");
    let probe = "gausswerk.tests/probe";
    let given = serde_json::json!({ "few": 3 });
    let output = run(&registry, probe, &given, &doc).expect("it runs");
    assert!(output.edit.is_none() && output.hand_back.is_none());
    // Its values, the higher SH, the active layer; then a refusal each.
    let (read, refusals) = output.message.split_once(": ").expect("both");
    assert_eq!(read, "true 3 9 layer [0]");
    let refusals: Vec<_> = refusals.split("; ").collect();
    assert_eq!(refusals.len(), 7, "{refusals:#?}");
    assert!(refusals[0].contains("isn't a number"), "{}", refusals[0]);
    assert!(refusals[1].contains("no parameter"), "{}", refusals[1]);
    for gpu in &refusals[2..4] {
        assert!(gpu.contains("can't use the GPU"), "{gpu}");
    }

    // One that crashes fails alone.
    let crashed = why(run(
        &registry,
        "gausswerk.tests/crash",
        &serde_json::json!({}),
        &doc,
    ));
    assert!(
        crashed.text.contains("The plugin stopped") || crashed.text.contains("the plugin stopped")
    );
    run(&registry, probe, &given, &doc).expect("it still runs");
}
