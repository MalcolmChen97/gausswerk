//! Reading the document and the scene, asking the app for layers, tools, the
//! camera and notices, hearing events, handing work to the GPU, and errors.

use super::*;

/// `document()` with splats 1 and 2 locked and 3 deleted, a hidden second
/// layer of two splats moved to (1, 2, 3), active, and a scale.
fn layered_document() -> Document {
    let mut doc = document();
    doc.set_flags(&[1, 2], SplatState::LOCKED, true);
    doc.set_flags(&[3], SplatState::DELETED, true);
    let mut cloud = SplatCloud::with_capacity(2, 0);
    for _ in 0..2 {
        cloud.positions.push([0.0; 3]);
        cloud.scales.push([-3.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(2.0);
        cloud.sh_dc.push([0.0; 3]);
    }
    let mut layer = gw_plugin_api::gw_core::Layer::new("b");
    layer.transform.translation = Vec3::new(1.0, 2.0, 3.0);
    layer.visible = false;
    doc.add_layer(layer, cloud, SplatState::default(), 1);
    doc.set_active_layer(1);
    doc.set_units_per_meter(Some(2.0));
    doc.set_up_axis(gw_plugin_api::gw_core::UpAxis::PosZ);
    doc
}

/// What Describe the Scene says of `layered_document()`.
const DESCRIBED: &str = "test (150000 splats), b (2 splats, hidden); active: b at \
    [1.0, 2.0, 3.0]; 1 hidden, 2 locked, 1 deleted; 2 units a meter, +Z up";

/// What a job says of the copy of it that it reads.
const COPIED: &str = "test shown, b hidden; b active at [1.0, 2.0, 3.0]; [150000, 2] splats; \
    1 hidden, 2 locked, 1 deleted; Some(2.0) units a meter; (0.0, 0.0, 1.0) up";

/// A plugin reads the layers, the active one, each splat's layer and
/// state, the scale and the up axis: in a menu item, and in a job, from its
/// copy.
#[test]
fn a_plugin_reads_layers_states_and_the_scale() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = layered_document();
    let actions = plugin
        .run_menu_item("describe", &doc)
        .expect("it runs")
        .actions;
    let [Action::Status(status)] = &actions[..] else {
        panic!("a status, not {actions:?}");
    };
    assert_eq!(status, DESCRIBED);

    let mut registry = Registry::default();
    registry.register(plugin);
    registry.register(load_tests(limits()).unwrap());
    let mut actions =
        run_in_app(&mut registry, "Describe the Scene in a Job", &doc).expect("it runs");
    let job = take_job(&mut actions).expect("a job asked for");
    let Ok(output) = run_job(job, None) else {
        panic!("the job fails");
    };
    assert_eq!(output.message, COPIED);
}

/// The notices among `actions`.
fn notices(actions: &[ToolAction]) -> Vec<(Notice, &str)> {
    actions
        .iter()
        .filter_map(|a| match a {
            ToolAction::Notify(notice, message) => Some((*notice, message.text.as_str())),
            _ => None,
        })
        .collect()
}

/// Hide Other Layers hides layers and keeps which in the scene's plugin
/// data; Show Hidden Layers reads it, shows them, drops it and frames the
/// scene; each says so in a notice.
#[test]
fn a_plugin_shows_and_hides_layers_and_keeps_data_in_the_scene() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = layered_document();
    doc.layer_mut(1).visible = true;

    let mut actions = run_in_app(&mut registry, "Hide Other Layers", &doc).expect("it runs");
    make_edits(&mut actions, &mut doc);
    assert!(!doc.layers()[0].visible && doc.layers()[1].visible);
    let kept = doc.plugin_data().get("gausswerk.example/hidden");
    assert_eq!(kept.map(String::as_str), Some("0"));
    assert_eq!(notices(&actions), [(Notice::Done, "Hid 1 layers")]);

    let mut actions = run_in_app(&mut registry, "Show Hidden Layers", &doc).expect("it runs");
    make_edits(&mut actions, &mut doc);
    assert!(doc.layers()[0].visible);
    assert!(doc.plugin_data().get("gausswerk.example/hidden").is_none());
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, ToolAction::MoveCamera(CameraMove::FrameScene)))
    );
    assert_eq!(
        notices(&actions),
        [(Notice::Done, "Showed the hidden layers")]
    );
}

/// What a plugin asks of the app is done once its call returns, in order:
/// the active layer, a tool, a camera move, a transform, a notice. A camera
/// move the app doesn't know fails, saying so.
#[test]
fn a_plugin_asks_the_app_for_a_layer_a_tool_the_camera_and_a_notice() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = layered_document();
    let actions = run_in_app(&mut registry, "Ask the App", &doc).expect("it runs");
    let asked: Vec<String> = actions
        .iter()
        .filter_map(|a| match a {
            ToolAction::SetActiveLayer(l) => Some(format!("layer {l}")),
            ToolAction::SetTool(tool) => Some(format!("tool {tool:?}")),
            ToolAction::MoveCamera(m) => Some(format!("camera {m:?}")),
            ToolAction::CommitTransform { delta, name } => {
                Some(format!("{name} by {}", delta.w_axis.truncate()))
            }
            ToolAction::Notify(notice, message) => Some(format!("{notice:?}: {message}")),
            ToolAction::Say(status) => Some(status.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        [
            "no camera move \"spin\"",
            "layer 0",
            "tool Some(\"gausswerk.select/box-select\")",
            "camera FrameSelection",
            "Move Right by [1, 0, 0]",
            "Warning: Asked the app\nIt does what was asked once this call returns",
        ]
    );
}

/// The plugin hears what happens in the app through its frame hook, and
/// later calls see what it heard.
#[test]
fn a_plugin_hears_what_happens() {
    let Some(plugin) = load_tests(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let events = [
        gw_plugin_api::AppEvent::Edited {
            name: "Box Select".into(),
        },
        gw_plugin_api::AppEvent::ToolChanged { tool: None },
        gw_plugin_api::AppEvent::Closed,
    ];
    for hook in registry.frame_hooks_mut() {
        hook.on_events(&events);
    }
    let doc = document();
    let actions = run_in_app(&mut registry, "Events Heard", &doc).expect("it runs");
    let heard = actions.iter().find_map(|a| match a {
        ToolAction::Say(status) => Some(status.as_str()),
        _ => None,
    });
    assert_eq!(
        heard,
        Some("Edited(\"Box Select\"); ToolChanged(None); Closed")
    );
}

#[test]
fn a_plugin_reads_the_document_in_chunks_and_asks_for_a_selection() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut doc = document();
    let actions = plugin
        .run_menu_item("faint", &doc)
        .expect("it runs")
        .actions;
    let [Action::Status(status)] = &actions[..] else {
        panic!("a status, not {actions:?}");
    };
    // Past the plugin's 65536-splat chunks; the hidden splat 0 is left out.
    let expected = SPLATS / 3 - 1;
    assert_eq!(status, &format!("{expected} faint splats"));
    let mut registry = Registry::default();
    registry.register(plugin);
    let actions = run_in_app(&mut registry, "Select Faint Splats", &doc).expect("it runs");
    let select = the_edit(actions);
    assert_eq!(select.name, "Select Faint Splats");
    make(select, &mut doc);
    assert_eq!(doc.selected_count(), expected);
    assert!(doc.is_selected(3) && !doc.is_selected(0) && !doc.is_selected(4));
}

#[test]
fn a_plugin_can_hand_work_to_the_gpu_and_keep_state() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let doc = document();
    let actions = plugin
        .run_menu_item("brighter", &doc)
        .expect("it runs")
        .actions;
    let [Action::SelectByFilter { shader, .. }] = &actions[..] else {
        panic!("a GPU selection, not {actions:?}");
    };
    assert!(shader.source.contains("fn keep"));
    // One white splat among grey ones raises the average a little above grey.
    let average = shader.params[0].0;
    assert!(average > 0.5 && average < 0.51, "{average}");

    // On, then off again: the plugin remembers between calls.
    let colors = |plugin: &WasmPlugin| match &plugin
        .run_menu_item("by-opacity", &doc)
        .unwrap()
        .actions[..]
    {
        [Action::SetSplatColors(shader)] => shader.is_some(),
        other => panic!("splat colors, not {other:?}"),
    };
    assert!(colors(&plugin));
    assert!(!colors(&plugin));
}

#[test]
fn errors_go_back_as_messages() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let empty = Document::new(SplatCloud::default(), "empty");
    let err = plugin.run_menu_item("brighter", &empty).unwrap_err();
    assert!(
        matches!(err, CallError::Plugin(ref m) if m == "no splats to compare"),
        "{err}"
    );
    assert!(plugin.run_menu_item("nope", &empty).is_err());
    assert!(plugin.broken().is_none(), "an error isn't a crash");
}

#[test]
#[cfg_attr(wcmp, ignore = "calls can't be stopped on wcmp")]
fn a_plugin_that_runs_too_long_is_stopped_and_switched_off() {
    let limits = Limits {
        time: Duration::from_millis(200),
        ..limits()
    };
    let Some(plugin) = load_tests(limits) else {
        return;
    };
    let doc = document();
    // Stopped at its limit, or the call would never return.
    let err = plugin.run_menu_item("loop", &doc).unwrap_err();
    assert!(matches!(err, CallError::Trapped(_)), "{err}");
    let why = plugin.broken().expect("switched off").to_owned();
    assert!(why.contains("interrupt"), "{why}");
    // Its other items don't run any more.
    let again = plugin.run_menu_item("select", &doc).unwrap_err();
    assert!(matches!(again, CallError::Trapped(ref w) if *w == why));
}
