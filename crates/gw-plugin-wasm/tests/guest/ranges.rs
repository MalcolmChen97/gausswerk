//! A histogram in a panel, on the example's Select by Range: its range dragged,
//! typed in and gone round, and what the panel makes of it.

use super::*;

/// The example's Select by Range panel with `values` measured, once `measure`
/// was chosen.
fn measured(measure: &str, values: Vec<f32>) -> Option<Harness<'static, App>> {
    let app = App::new(load(limits())?, "Select by Range");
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

/// Drags on the histogram `name` between two places on it, and returns the
/// selections asked for: their key and the splats selected.
fn drag(harness: &mut Harness<'_, App>, name: &str, from: f32, to: f32) -> Vec<(StepKey, u32)> {
    let rect = harness.get_by_label(name).rect();
    let at = |t: f32| rect.left_top() + egui::vec2(t, 0.5) * rect.size();
    harness.drag_at(at(from));
    harness.step();
    harness.hover_at(at((from + to) / 2.0));
    harness.run();
    harness.hover_at(at(to));
    harness.run();
    harness.drop_at(at(to));
    harness.run();
    selections(harness)
}

fn selections(harness: &mut Harness<'_, App>) -> Vec<(StepKey, u32)> {
    let App { actions, doc, .. } = harness.state_mut();
    let replaced = std::mem::take(actions).into_iter().filter_map(|a| match a {
        ToolAction::ReplaceEdit { key, named } => {
            let mut history = make(named, doc);
            let selected = doc.selected_count() as u32;
            history.undo(doc);
            Some((key, selected))
        }
        _ => None,
    });
    replaced.collect()
}

#[test]
fn a_range_is_dragged_on_a_histogram() {
    // As bright as their place among the splats.
    let values = (0..SPLATS).map(|i| i as f32 / SPLATS as f32).collect();
    let Some(mut harness) = measured("Brightness", values) else {
        return;
    };
    harness.get_by_label("150,000 splats");
    harness.get_by_label("of 150,000 measured");

    let near = |n: u32, part: f32| (n as f32 / SPLATS as f32 - part).abs() < 0.02;
    let made = drag(&mut harness, "Brightness", 0.25, 0.5);
    assert!(made.len() > 1, "at every move: {made:?}");
    let (key, last) = *made.last().unwrap();
    assert!(made.iter().all(|(k, _)| *k == key), "one undo step");
    assert!(near(last, 0.25), "{last}");

    // Its end alone, then past the edge.
    let (_, last) = *drag(&mut harness, "Brightness", 0.5, 0.75).last().unwrap();
    assert!(near(last, 0.5), "{last}");
    let (_, last) = *drag(&mut harness, "Brightness", 0.75, 1.2).last().unwrap();
    assert!(near(last, 0.75), "{last}");

    harness.get_by_label("Invert").click();
    harness.run();
    let (_, last) = *selections(&mut harness).last().unwrap();
    assert!(near(last, 0.25), "{last}");
}

#[test]
fn a_range_of_what_goes_round_may_start_after_its_end() {
    // A grey, which has none, then red, yellow, green and blue.
    let Some(mut harness) = measured("Hue", vec![-1.0, 10.0, 60.0, 120.0, 240.0]) else {
        return;
    };
    harness.get_by_label("4 splats");
    // Up to yellow, then its start is dragged past its end to blue.
    let (_, last) = *drag(&mut harness, "Hue", 0.1, 0.25).last().unwrap();
    assert_eq!(last, 1);
    let (_, last) = *drag(&mut harness, "Hue", 0.1, 0.6).last().unwrap();
    assert_eq!(last, 3, "blue, red and yellow");
    harness.get_by_label("3 splats");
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
    let (_, last) = *drag(&mut harness, "Size", 0.5, 0.9).last().unwrap();
    assert!((390..420).contains(&last), "{last}");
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
