//! The color seen in the viewport (`requests.ask-color`), asked for by a tool.

use super::tools::{ToolApp, step_answered, tool_harness};
use super::*;

/// The color the plugin's frame hook asked for since the last call.
fn asked(harness: &mut Harness<'_, ToolApp>) -> (RequestId, [f32; 2], f32, bool) {
    let mut asked = harness
        .state_mut()
        .actions
        .drain(..)
        .filter_map(|a| match a {
            ToolAction::Ask {
                asker: Asker::Hook(0),
                id,
                request: Request::Color { at, radius, lit },
            } => Some((id, at, radius, lit)),
            _ => None,
        });
    let color = asked.next().expect("a color asked for");
    assert!(asked.next().is_none(), "one a click");
    color
}

#[test]
fn a_tool_copies_the_color_seen_where_it_is_clicked() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut harness = tool_harness(ToolApp::new(registry, "Read Color"));
    harness.run();
    let pos = harness.state().at(100.0, 80.0);
    let cases = [
        (false, Some(Vec3::new(0.2, 0.4, 0.8)), "Copied #3366cc"),
        (true, None, "Nothing is seen there"),
    ];
    for (lit, seen, says) in cases {
        let modifiers = egui::Modifiers {
            shift: lit,
            ..Default::default()
        };
        harness.event(egui::Event::ModifiersChanged(modifiers));
        harness.hover_at(pos);
        step_answered(&mut harness);
        harness.state_mut().actions.clear();
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            });
        }
        step_answered(&mut harness);
        let (id, at, radius, with_light) = asked(&mut harness);
        assert_eq!((at, radius, with_light), ([100.0, 80.0], 3.0, lit));
        let state = harness.state_mut();
        state.answer_hook(id, Answer::Color(seen));
        step_answered(&mut harness);
        let actions = &harness.state().actions;
        let said = actions
            .iter()
            .any(|a| matches!(a, ToolAction::Say(s) if s == says));
        assert!(said, "{says}");
        let copied = (actions.iter()).find_map(|a| match a {
            ToolAction::CopyText(text) => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(copied, seen.map(|_| "#3366cc"));
    }
}
