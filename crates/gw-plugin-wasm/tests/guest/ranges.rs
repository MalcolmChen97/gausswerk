//! A histogram in a panel, on the example's Select by Range: its range dragged,
//! typed in and gone round, and what the panel makes of it.

use gw_plugin_api::gw_core::{Layer, SelectionShape};

use super::*;

/// The example's Select by Range panel with `values` measured, once `measure`
/// was chosen.
fn measured(measure: &str, values: Vec<f32>) -> Option<Harness<'static, App>> {
    measured_in(document(), measure, values)
}

/// [`measured`], of the splats of `doc`.
fn measured_in(doc: Document, measure: &str, values: Vec<f32>) -> Option<Harness<'static, App>> {
    let mut app = App::new(load(limits())?, "Select by Range");
    app.doc = doc;
    let mut harness = harness(app);
    harness.run();
    assert!(harness.query_by_label("Invert").is_some());
    if measure == "Hue" {
        harness.get_by_label("Measure").click();
    } else {
        harness.get_by_role(egui::accesskit::Role::ComboBox).click();
        harness.run();
        // Above the options they're for.
        let top = |label| harness.get_by_label(label).rect().top();
        assert!(top("Color") < top("Brightness") && top("Brightness") < top("Shape"));
        assert!(top("Shape") < top("Size"));
        harness.get_by_label(measure).click();
    }
    harness.run();
    let asked = harness.state_mut().hook_asked();
    let [(id, Request::Values(_))] = &asked[..] else {
        panic!("asked for {asked:?}");
    };
    let answer = Answer::Values(Ok(values));
    harness.state_mut().answer_hook(*id, answer);
    harness.run();
    harness.state_mut().actions.clear();
    Some(harness)
}

/// Drags on the histogram `name` between two places on it: how many splats the
/// panel says the range holds then. Every move shows them, and the let-go
/// selects them, as one result.
fn drag(harness: &mut Harness<'_, App>, name: &str, from: f32, to: f32) -> u32 {
    let rect = harness.get_by_label(name).rect();
    let at = |t: f32| rect.left_top() + egui::vec2(t, 0.5) * rect.size();
    harness.state_mut().actions.clear();
    harness.drag_at(at(from));
    harness.step();
    harness.hover_at(at((from + to) / 2.0));
    harness.run();
    harness.hover_at(at(to));
    harness.run();
    let shown = selections(harness);
    assert!(!shown.is_empty() && shown.iter().all(|step| !step.finish));
    harness.drop_at(at(to));
    harness.run();
    let steps = selections(harness);
    let (made, before) = steps.split_last().expect("selected");
    assert!(made.finish && before.iter().all(|step| !step.finish));
    let mut keys = shown.iter().chain(before).map(|step| step.amend);
    assert!(made.amend.is_some() && keys.all(|key| key == made.amend));
    held(harness)
}

fn selections(harness: &mut Harness<'_, App>) -> Vec<SelectionStep> {
    let actions = std::mem::take(&mut harness.state_mut().actions);
    let steps = actions.into_iter().filter_map(|a| match a {
        ToolAction::Select(step) => Some(step),
        _ => None,
    });
    steps.collect()
}

/// The range the filter of `step` keeps, and whether what's outside it.
fn kept(step: &SelectionStep) -> (f32, f32, bool) {
    match &step.shape {
        SelectionShape::Shader(filter) => {
            let [start, end, inverted, _] = filter.params[1];
            (start, end, inverted > 0.5)
        }
        other => panic!("a filter, not {other:?}"),
    }
}

/// How many splats the footer says the range holds.
fn held(harness: &Harness<'_, App>) -> u32 {
    let mut said = harness.get_all_by(|node| {
        let label = node.label().or(node.value()).unwrap_or_default();
        // Not a bar's hint, which says at what value.
        label.ends_with(" splats") && !label.contains(':')
    });
    // Its widget, and the text in it.
    let label = said.next().and_then(|node| {
        let node = node.accesskit_node();
        node.label().or(node.value())
    });
    let label = label.expect("how many splats");
    let count = label.trim_end_matches(" splats").replace(',', "");
    count.parse().expect("a count")
}

#[test]
fn a_range_is_dragged_on_a_histogram() {
    // As bright as their place among the splats.
    let values = (0..SPLATS).map(|i| i as f32 / SPLATS as f32).collect();
    let Some(mut harness) = measured("Brightness", values) else {
        return;
    };
    harness.get_by_label("150,000 splats");
    harness.get_by_label("of 150,000 in the layer");

    let near = |n: u32, part: f32| (n as f32 / SPLATS as f32 - part).abs() < 0.02;
    let n = drag(&mut harness, "Brightness", 0.25, 0.5);
    assert!(near(n, 0.25), "{n}");
    // Its end alone, then past the edge.
    let n = drag(&mut harness, "Brightness", 0.5, 0.75);
    assert!(near(n, 0.5), "{n}");
    let n = drag(&mut harness, "Brightness", 0.75, 1.2);
    assert!(near(n, 0.75), "{n}");

    harness.get_by_label("Invert").click();
    harness.run();
    let n = held(&harness);
    assert!(near(n, 0.25), "{n}");
    let steps = selections(&mut harness);
    let [made] = &steps[..] else {
        panic!("one selection, not {steps:?}");
    };
    let (start, end, inverted) = kept(made);
    assert!(made.finish && inverted);
    assert!(
        (start - 0.25).abs() < 0.02 && end == f32::MAX,
        "{start} to {end}"
    );
}

/// A selection lies in the active layer, and so do the splats the panel shows.
#[test]
fn a_range_is_of_the_active_layers_splats() {
    let mut doc = document();
    let one = document().splats().subset(&[1]);
    doc.add_layer(Layer::new("b"), one, SplatState::default(), 1);
    // The other layer's splat brighter than most.
    let mut values: Vec<f32> = (0..SPLATS).map(|i| i as f32 / SPLATS as f32).collect();
    values.push(0.9);
    let Some(mut harness) = measured_in(doc, "Brightness", values) else {
        return;
    };
    harness.get_by_label("of 150,000 in the layer");
    let before = drag(&mut harness, "Brightness", 0.5, 1.2);
    harness.state_mut().doc.set_active_layer(1);
    harness.run();
    // All of it: the range was the other's.
    harness.get_by_label("of 1 in the layer");
    assert_eq!(held(&harness), 1);
    assert_eq!(drag(&mut harness, "Brightness", 0.2, 0.5), 0);
    harness.state_mut().doc.set_active_layer(0);
    harness.run();
    assert!(before < 80_000 && held(&harness) == 150_000);
}

#[test]
fn a_range_of_what_goes_round_may_start_after_its_end() {
    // A grey, which has none, then red, yellow, green and blue.
    let Some(mut harness) = measured("Hue", vec![-1.0, 10.0, 60.0, 120.0, 240.0]) else {
        return;
    };
    harness.get_by_label("4 splats");
    // Up to yellow, then its start is dragged past its end to blue.
    assert_eq!(drag(&mut harness, "Hue", 0.1, 0.25), 1);
    let round = drag(&mut harness, "Hue", 0.1, 0.6);
    assert_eq!(round, 3, "blue, red and yellow");
}

#[test]
fn a_size_shows_as_many_digits_as_it_needs() {
    // One so large that the others would be in one bar: it's beyond the edge.
    let mut values: Vec<f32> = (0..1000).map(|i| 0.001 + i as f32 * 1e-6).collect();
    values[7] = 50.0;
    let Some(mut harness) = measured("Size", values) else {
        return;
    };
    let role = egui::accesskit::Role::SpinButton;
    let number = |harness: &Harness<'_, App>, k| {
        let number = harness.get_all_by_role(role).nth(k).unwrap();
        number.accesskit_node().value().unwrap_or_default()
    };
    assert_eq!(number(&harness, 0), "0.00101");
    assert_eq!(number(&harness, 1), "0.00199");
    harness.get_by_label("1,000 splats");
    let n = drag(&mut harness, "Size", 0.5, 0.9);
    assert!((390..420).contains(&n), "{n}");
}

/// What a setter can't take is turned away, and the plugin hears why.
#[test]
fn setters_say_what_they_cant_take() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let widgets = plugin.view("refused", &document()).unwrap();
    let said: Vec<_> = (widgets.iter().skip(4)).map(|w| w.label.as_str()).collect();
    assert_eq!(
        said,
        [
            "0 digits (1 to 15 expected)",
            "16 decimals (at most 15)",
            "`set-pressed` doesn't fit widget \"number\"",
            "a heading above option 2 of 2",
            "2 hints for 1 bars",
            "a height of 0 (above 0, up to 1000 expected)",
            "`set-wraps` doesn't fit widget \"choice\"",
            "`set-reveal` doesn't fit widget \"\"",
        ]
    );
}
