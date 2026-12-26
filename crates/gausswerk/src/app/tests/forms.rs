//! Panels written as data (`gw_plugin_kit::form`): that they behave as ones
//! drawn with egui, and pictures of them.

use gw_plugin_api::icons;
use gw_plugin_kit::form;
use gw_plugin_kit::widgets::value_line;

use super::*;

/// What a panel's widgets change.
#[derive(Clone, Debug, Default, PartialEq)]
struct Values {
    share: f32,
    on: bool,
    clicks: usize,
}

const LABELS: [&str; 3] = ["Share", "Refine", "Apply"];

fn with_egui(ui: &mut egui::Ui, values: &mut Values) {
    value_line(ui, LABELS[0], (&mut values.share, &0.0), "0", |ui, v| {
        ui.add(egui::Slider::new(v, 0.0..=100.0))
    });
    ui.checkbox(&mut values.on, LABELS[1]);
    if ui.button(LABELS[2]).clicked() {
        values.clicks += 1;
    }
}

fn with_form(ui: &mut egui::Ui, values: &mut Values) {
    form::show(ui, |form| {
        form.slider(LABELS[0], (&mut values.share, 0.0), 0.0..=100.0);
        form.checkbox(LABELS[1], &mut values.on);
        if form.button(LABELS[2]).clicked() {
            values.clicks += 1;
        }
    });
}

/// The same input to a panel drawn with egui and to one written as data gives
/// the same values after every frame: none is answered late.
#[test]
fn a_form_answers_in_the_frame_egui_does() {
    let size = egui::vec2(300.0, 200.0);
    let build = |panel: fn(&mut egui::Ui, &mut Values)| {
        let builder = Harness::builder().with_size(size);
        builder.build_ui_state(panel, Values::default())
    };
    let mut panels = [build(with_egui), build(with_form)];
    let mut frames = Vec::new();
    let mut input = |panels: &mut [Harness<'_, Values>; 2], event: Event| {
        let values = panels.each_mut().map(|panel| {
            panel.event(event.clone());
            panel.step();
            panel.state().clone()
        });
        assert_eq!(values[0], values[1], "after {event:?}");
        frames.push(values[0].clone());
    };
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for panel in &mut panels {
        panel.run_steps(3);
    }
    // The slider's track, which has no name of its own: from its number.
    let line = panels[0].get_by_label(LABELS[0]).rect();
    let track = |x: f32| egui::pos2(line.right() + x, line.center().y);
    input(&mut panels, Event::PointerMoved(track(30.0)));
    input(&mut panels, press(track(30.0), true));
    for k in 1..=6 {
        input(
            &mut panels,
            Event::PointerMoved(track(30.0 + 10.0 * k as f32)),
        );
    }
    input(&mut panels, press(track(90.0), false));
    for label in &LABELS[1..] {
        let at = panels[0].get_by_label(label).rect().center();
        assert_eq!(at, panels[1].get_by_label(label).rect().center());
        input(&mut panels, Event::PointerMoved(at));
        input(&mut panels, press(at, true));
        input(&mut panels, press(at, false));
    }
    let last = frames.last().unwrap();
    assert!(last.on && last.clicks == 1, "{last:?}");
    let shares: std::collections::BTreeSet<_> = frames.iter().map(|v| v.share.to_bits()).collect();
    assert!(
        shares.len() > 5,
        "the slider followed the pointer: {frames:?}"
    );
}

/// Pictures of a command's panel and of Select by Attributes with rules of
/// every look (a strip of colors, a logarithmic axis, no limits, a reference).
#[test]
fn panels_drawn_from_data_shots() {
    let mut cloud = grid_cloud();
    for (i, s) in cloud.scales.iter_mut().enumerate() {
        *s = [(0.002 + 0.0001 * (i % 100) as f32).ln(); 3];
    }
    let mut harness = or_skip!(harness_with(cloud));
    harness.set_size(egui::vec2(1100.0, 1100.0));
    open_panel(&mut harness, "Decimate");
    harness.get_by_label("Advanced").click();
    harness.run_steps(20);
    shot(&mut harness, "form_decimate");

    open_panel(&mut harness, "Select by Attributes");
    harness.run_steps(20);
    let pick = |harness: &mut Harness<'_, GausswerkApp>, menu: String, item: &str| {
        harness.get_by_label(&menu).click();
        harness.run_steps(2);
        harness.get_by_label(item).click();
        harness.run_steps(10);
    };
    pick(&mut harness, format!("{} Presets", icons::FUNNEL), "Sky");
    pick(&mut harness, format!("{} Add rule", icons::PLUS), "Height");
    shot(&mut harness, "form_attributes_sky");
    scroll_into_view(&mut harness, |h| h.get_by_label("Clear rules"));
    harness.get_by_label("Clear rules").click();
    harness.run_steps(5);
    shot(&mut harness, "form_attributes_empty");
    for rule in ["Color difference", "Distance", "Elongation"] {
        pick(&mut harness, format!("{} Add rule", icons::PLUS), rule);
    }
    shot(&mut harness, "form_attributes_references");
}
