//! Previews (`editing.open-preview`): shown each frame until the edit is made,
//! by a tool made a command and by a panel, and dropped when they should be.

use gw_plugin_api::gw_core::{Edit, LayerChange};
use gw_plugin_api::{RunState, gw_core};

use super::tools::{ToolApp, gizmo_bounds, step_answered, tool_harness, with_tool};
use super::*;

/// What a step of the harness asks for that shows or changes the document:
/// the edits previewed, then those made, after which none is shown any more.
/// (A step is a frame per event waiting, or one.)
fn frame<S>(
    harness: &mut Harness<'_, S>,
    actions: fn(&mut S) -> &mut Vec<ToolAction>,
) -> (Vec<Edit>, Vec<Named>) {
    actions(harness.state_mut()).clear();
    harness.step();
    let (mut shown, mut made) = (Vec::new(), Vec::new());
    for action in actions(harness.state_mut()).drain(..) {
        match action {
            ToolAction::Preview(edit) => {
                assert_eq!(made, [], "shown with or after the edit that ends it");
                shown.push(edit);
            }
            ToolAction::Edit(named) => made.push(named),
            _ => {}
        }
    }
    (shown, made)
}

/// The edits `step` first gives, within a few frames.
fn until_made(mut step: impl FnMut() -> Vec<Named>) -> Vec<Named> {
    (0..10)
        .map(|_| step())
        .find(|made| !made.is_empty())
        .expect("an edit")
}

fn tool_frame(harness: &mut Harness<'_, ToolApp>) -> (Vec<Edit>, Vec<Named>) {
    frame(harness, |app| &mut app.actions)
}

/// The crop `edits`, one of layer 0's crop, sets.
fn the_crop(edits: &[Edit]) -> &Crop {
    match edits {
        [
            Edit::ChangeLayer {
                layer: 0,
                change: LayerChange::Crop(Some(crop)),
            },
        ] => crop,
        other => panic!("one edit of layer 0's crop, not {other:?}"),
    }
}

/// Crop to Box in a viewport seen from 5 along z, with a box placed at the
/// middle of the scene; none without the component. The layer has a crop
/// already, and is moved by 1 along y.
fn cropping() -> Option<Harness<'static, ToolApp>> {
    let plugin = load(limits())?;
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut app = ToolApp::new(registry, "Crop to Box");
    app.view = ViewInfo {
        view: look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y),
        proj: perspective(0.8, 1.0, 0.1, 100.0),
    };
    let layer = app.doc.layer_mut(0);
    layer.transform.translation = Vec3::Y;
    layer.crop = Some(Crop::around(CropShape::Sphere, Vec3::ZERO, Vec3::ONE));
    let mut harness = tool_harness(app);
    harness.run();
    assert_eq!(tool_frame(&mut harness), (vec![], vec![]));

    let center = harness.state().viewport.center();
    harness.drag_at(center);
    step_answered(&mut harness);
    harness.drop_at(center);
    step_answered(&mut harness);
    let picks = harness.state_mut().picks();
    let id = picks.first().expect("a pick for the click").1;
    harness.state_mut().answer_pick(id, Some(Vec3::ZERO));
    step_answered(&mut harness);
    Some(harness)
}

#[test]
fn a_command_shows_its_result_until_its_applied_as_one_edit() {
    let Some(mut harness) = cropping() else {
        return;
    };
    // Every frame, though the plugin is asked nothing; in the layer's space,
    // after the volume it had.
    for _ in 0..3 {
        let (shown, made) = tool_frame(&mut harness);
        let crop = the_crop(&shown);
        assert_eq!(crop.volumes.len(), 2);
        assert_eq!(crop.volumes[0].shape, CropShape::Sphere);
        let added = &crop.volumes[1];
        let at = added.volume.translation;
        assert!(at.abs_diff_eq(-Vec3::Y, 1e-5), "{at}");
        assert!(added.shape == CropShape::Box && added.enabled && !added.cut);
        assert_eq!(made, []);
    }

    let (shown, _) = tool_frame(&mut harness);
    let placed = the_crop(&shown).volumes[1].volume;

    // It follows the gizmo's drag, and stays once that's let go.
    let grab = harness.state().viewport.center() + egui::vec2(60.0, 0.0);
    harness.hover_at(grab);
    step_answered(&mut harness);
    harness.drag_at(grab);
    step_answered(&mut harness);
    harness.hover_at(grab + egui::vec2(40.0, 0.0));
    step_answered(&mut harness);
    let (shown, made) = tool_frame(&mut harness);
    let moved = the_crop(&shown).volumes[1].volume;
    assert_ne!(moved, placed);
    assert_eq!(made, []);
    harness.drop_at(grab + egui::vec2(40.0, 0.0));
    step_answered(&mut harness);
    let (shown, made) = tool_frame(&mut harness);
    let last = the_crop(&shown).clone();
    assert_eq!(made, []);

    // Applied: the edit is what was shown, made in the first frame that
    // doesn't show it. The preview keeps the plugin's frame hook from making
    // edits, so the tool makes it.
    with_tool(harness.state_mut(), |tool, ctx| tool.run_action(ctx));
    let made = until_made(|| {
        let (shown, made) = tool_frame(&mut harness);
        assert!(!shown.is_empty() || !made.is_empty(), "shown until made");
        made
    });
    let [made] = &made[..] else {
        panic!("one edit, not {made:?}");
    };
    assert_eq!(made.name, "Crop to Box");
    assert_eq!(the_crop(std::slice::from_ref(&made.edit)), &last);
    let app = harness.state_mut();
    assert_eq!(app.tool().run_state(), RunState::Made);
    make(made.clone(), &mut app.doc);
    assert_eq!(app.doc.layers()[0].crop.as_ref(), Some(&last));
    assert_eq!(tool_frame(&mut harness), (vec![], vec![]));
}

/// The box placed by numbers, X, Y and Z on one line: its field dragged, the
/// gizmo and the preview follow, and the others stay as they were.
#[test]
fn a_box_is_moved_and_sized_by_numbers() {
    let Some(mut harness) = cropping() else {
        return;
    };
    // Its options, drawn anew now that there's a box.
    step_answered(&mut harness);
    let shown = |harness: &mut Harness<'_, ToolApp>| {
        let (shown, made) = tool_frame(harness);
        assert_eq!(made, []);
        the_crop(&shown).volumes[1].volume
    };
    let mut drag = |field: &str, by: f32| {
        let at = harness.get_by_label(field).rect().center();
        harness.drag_at(at);
        step_answered(&mut harness);
        let to = at + egui::vec2(by, 0.0);
        harness.hover_at(to);
        step_answered(&mut harness);
        harness.drop_at(to);
        step_answered(&mut harness);
        step_answered(&mut harness);
        (shown(&mut harness), gizmo_bounds(&harness))
    };
    let (before, gizmo) = drag("Position X", 0.0);
    let (moved, gizmo_after) = drag("Position X", 60.0);
    let by = moved.translation - before.translation;
    assert!(by.x > 0.2 && by.y.abs() < 1e-5 && by.z.abs() < 1e-5, "{by}");
    assert_ne!(gizmo, gizmo_after);
    // As far down as it goes, which is short of nothing.
    let (sized, _) = drag("Size Y", -2000.0);
    assert!((sized.scale.y - 0.0005).abs() < 1e-6, "{}", sized.scale);
    assert_eq!(sized.scale.x, moved.scale.x);
}

#[test]
fn a_tools_preview_goes_when_cancelled_or_left_or_when_it_no_longer_fits() {
    let gone = |harness: &mut Harness<'_, ToolApp>| {
        step_answered(harness);
        step_answered(harness);
        assert_eq!(tool_frame(harness), (vec![], vec![]));
    };
    let Some(mut harness) = cropping() else {
        return;
    };
    // Cancelled: the plugin shows nothing in its place.
    assert!(harness.state_mut().tool().cancel());
    gone(&mut harness);
    assert_eq!(gizmo_bounds(&harness), None);

    let mut harness = cropping().expect("as before");
    harness.state_mut().tool().deactivate();
    gone(&mut harness);

    // Another edit is fine; its layer gone isn't, though it comes back.
    let mut harness = cropping().expect("as before");
    harness
        .state_mut()
        .doc
        .set_flags(&[1], SplatState::LOCKED, true);
    the_crop(&tool_frame(&mut harness).0);
    harness.state_mut().doc.layer_mut(0).removed = true;
    assert_eq!(tool_frame(&mut harness), (vec![], vec![]));
    harness.state_mut().doc.layer_mut(0).removed = false;
    gone(&mut harness);
}

/// What a plugin finds out later is shown for the panel that asked, while
/// it's open, until it's applied or cancelled.
#[test]
fn a_panel_previews_what_the_gpu_answered() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Brightness"));
    harness.run();
    let panel_frame =
        |harness: &mut Harness<'_, App>| frame(harness, |app: &mut App| &mut app.actions);
    let brightness = |edit: &Edit| match edit {
        Edit::ChangeLayer {
            layer: 0,
            change: LayerChange::Adjust(adjust),
        } => adjust.brightness,
        other => panic!("an edit of layer 0's color, not {other:?}"),
    };
    let ask = |harness: &mut Harness<'_, App>| {
        harness.get_by_label("Auto Level").click();
        harness.run();
        let asked = harness.state_mut().hook_asked();
        let answer = Answer::Values(Ok(vec![0.25; SPLATS]));
        harness.state_mut().answer_hook(asked[0].0, answer);
    };
    ask(&mut harness);
    harness.run();
    for _ in 0..2 {
        let (shown, made) = panel_frame(&mut harness);
        assert_eq!(shown.iter().map(brightness).collect::<Vec<_>>(), [2.0]);
        assert_eq!(made, []);
    }
    harness.get_by_label("Cancel").click();
    harness.run();
    assert_eq!(panel_frame(&mut harness), (vec![], vec![]));

    // Closed before the answer: shown once it's open again.
    ask(&mut harness);
    harness.state_mut().panel = "Layers (Example)";
    step_answered(&mut harness);
    step_answered(&mut harness);
    assert_eq!(panel_frame(&mut harness), (vec![], vec![]));
    harness.state_mut().panel = "Brightness";
    step_answered(&mut harness);
    step_answered(&mut harness);
    assert_eq!(panel_frame(&mut harness).0.len(), 1);
    harness.get_by_label("Apply").click();
    let made = until_made(|| panel_frame(&mut harness).1);
    assert_eq!(made[0].name, "Auto Level");
    assert_eq!(brightness(&made[0].edit), 2.0);
    assert_eq!(panel_frame(&mut harness), (vec![], vec![]));
}

/// The step of a selection the last frame asked for.
fn selection(harness: &mut Harness<'_, App>) -> Option<SelectionStep> {
    harness.state_mut().actions.clear();
    harness.step();
    let actions = harness.state_mut().actions.drain(..);
    actions.into_iter().find_map(|a| match a {
        ToolAction::Select(step) => Some(step),
        _ => None,
    })
}

/// A filter's preview is a selection asked for at each frame, during which the
/// app makes no edits: its panel goes on being dragged and heard, an
/// edit it asks for waits until the preview has ended, and another's
/// selection keeps it from beginning.
#[test]
fn a_panel_previews_a_filter_and_ends_it_for_an_edit() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Brightness"));
    harness.run();
    let selecting = Busy {
        selection: true,
        ..Busy::default()
    };
    let slider = harness.get_by_role(gw_plugin_api::egui::accesskit::Role::Slider);
    let rect = slider.rect();
    harness.drag_at(rect.right_center() - egui::vec2(8.0, 0.0));
    step_answered(&mut harness);
    step_answered(&mut harness);
    let shown = selection(&mut harness).expect("shown");
    assert!(shown.begin && !shown.finish && shown.amend.is_some());
    let kept = |step: &SelectionStep| match &step.shape {
        SelectionShape::Shader(filter) => filter.params[0][0],
        other => panic!("a filter, not {other:?}"),
    };
    // As the app has it while the stroke is under way.
    harness.state_mut().busy = selecting.clone();
    harness.hover_at(rect.center());
    step_answered(&mut harness);
    step_answered(&mut harness);
    let moved = selection(&mut harness).expect("still shown");
    assert!(!moved.finish && kept(&moved) < kept(&shown), "{moved:?}");

    harness.drop_at(rect.center());
    let made = (0..10).find_map(|_| selection(&mut harness).filter(|s| s.finish));
    assert_eq!(made.expect("made").amend, shown.amend);
    // Read back by the app, then done.
    assert!(selection(&mut harness).is_none());
    harness.state_mut().busy = Busy::default();
    assert!(selection(&mut harness).is_none());

    // Not its own stroke: it waits.
    harness.drag_at(rect.center());
    step_answered(&mut harness);
    harness.hover_at(rect.center() + egui::vec2(20.0, 0.0));
    harness.step();
    harness.state_mut().busy = selecting.clone();
    for _ in 0..3 {
        assert!(selection(&mut harness).is_none());
    }
    harness.state_mut().busy = Busy::default();
    let shown = (0..3).find_map(|_| selection(&mut harness));
    assert!(!shown.expect("shown now").finish);

    // Closed, it ends, and doesn't come back.
    harness.state_mut().panel = "Layers (Example)";
    harness.step();
    harness.state_mut().panel = "Brightness";
    assert!(selection(&mut harness).is_none());
}

/// The opacity slider of the example's Layers panel.
#[test]
fn a_panel_previews_a_slider_while_its_dragged_and_open() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut harness = harness(App::new(plugin, "Layers (Example)"));
    harness.run();
    let panel_frame =
        |harness: &mut Harness<'_, App>| frame(harness, |app: &mut App| &mut app.actions);
    let opacity = |edit: &Edit| match edit {
        Edit::ChangeLayer {
            layer: 0,
            change: LayerChange::Adjust(adjust),
        } => adjust.opacity,
        other => panic!("an edit of layer 0's color, not {other:?}"),
    };
    let slider = harness.get_by_role(gw_plugin_api::egui::accesskit::Role::Slider);
    let rect = slider.rect();
    harness.drag_at(rect.right_center() - egui::vec2(8.0, 0.0));
    step_answered(&mut harness);
    harness.hover_at(rect.center());
    step_answered(&mut harness);
    for _ in 0..3 {
        let (shown, made) = panel_frame(&mut harness);
        assert_eq!((shown.len(), made.len()), (1, 0));
        let shown = opacity(&shown[0]);
        assert!((0.2..0.8).contains(&shown), "{shown}");
    }
    // Another panel is open: the layer looks as it is.
    harness.state_mut().panel = "Brightness";
    assert_eq!(panel_frame(&mut harness), (vec![], vec![]));
    harness.state_mut().panel = "Layers (Example)";
    let (shown, _) = panel_frame(&mut harness);
    let dragged = opacity(&shown[0]);

    harness.drop_at(rect.center());
    let made = until_made(|| {
        let (shown, made) = panel_frame(&mut harness);
        assert!(!shown.is_empty() || !made.is_empty(), "shown until made");
        made
    });
    assert_eq!(made[0].name, "Layer Opacity");
    assert_eq!(opacity(&made[0].edit), dragged);
    let doc = &mut harness.state_mut().doc;
    let before = gw_core::ColorAdjust::default();
    let history = make(made[0].clone(), doc);
    assert_eq!(doc.layers()[0].adjust.opacity, dragged);
    undo(history, doc);
    assert_eq!(doc.layers()[0].adjust, before);
    assert_eq!(panel_frame(&mut harness), (vec![], vec![]));
}
