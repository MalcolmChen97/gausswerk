//! Lists and trees in panels, on the example's Layers panel: items picked,
//! renamed in their place and dragged onto each other, their menus, and the
//! branches they're under.

use super::edits::{open_menu, three_layers};
use super::*;

/// The example's Layers panel on [`three_layers`]: b (cropped), c and the
/// first layer, from the top.
fn layers() -> Option<Harness<'static, App>> {
    let mut app = App::new(load(limits())?, "Layers (Example)");
    app.doc = three_layers();
    let mut harness = harness(app);
    // Double clicks, however long the harness's frames take.
    (harness.ctx).options_mut(|o| o.input_options.max_double_click_delay = 60.0);
    harness.run();
    Some(harness)
}

/// The names of the edits asked for so far, which are made.
fn made(harness: &mut Harness<'_, App>) -> Vec<String> {
    let app = harness.state_mut();
    let names = app.actions.iter().filter_map(|a| match a {
        ToolAction::Edit(named) => Some(named.name.to_string()),
        _ => None,
    });
    let names = names.collect();
    app.apply_edits();
    harness.run();
    names
}

/// Drags the item `from` to `t` of the height of `to`, and lets it go if
/// `drop`.
fn drag(harness: &mut Harness<'_, App>, from: &str, (to, t): (&str, f32), drop: bool) {
    let start = harness.get_by_label(from).rect().center();
    let target = harness.get_by_label(to).rect();
    let end = target.min + egui::vec2(0.5, t) * target.size();
    harness.drag_at(start);
    harness.step();
    harness.hover_at(start + (end - start) / 2.0);
    harness.step();
    harness.hover_at(end);
    harness.run();
    if drop {
        harness.drop_at(end);
        harness.run();
    }
}

#[test]
fn an_item_is_dropped_beside_or_onto_another() {
    let Some(mut harness) = layers() else {
        return;
    };
    assert_eq!(harness.state().doc.layer_order(), [0, 2, 1]);
    // c above b, then below it again.
    drag(&mut harness, "c", ("b cropped", 0.1), true);
    assert_eq!(made(&mut harness), ["Move c"]);
    assert_eq!(harness.state().doc.layer_order(), [0, 1, 2]);
    drag(&mut harness, "c", ("b cropped", 0.9), true);
    assert_eq!(made(&mut harness), ["Move c"]);
    assert_eq!(harness.state().doc.layer_order(), [0, 2, 1]);

    // On itself, or on a crop volume, which takes none, it stays.
    drag(&mut harness, "c", ("c", 0.9), true);
    assert_eq!(made(&mut harness), Vec::<String>::new());
    // Escape lets go of it.
    drag(&mut harness, "c", ("b cropped", 0.5), false);
    harness.key_press(egui::Key::Escape);
    harness.run();
    let b = harness.get_by_label("b cropped").rect().center();
    harness.drop_at(b);
    harness.run();
    assert_eq!(made(&mut harness), Vec::<String>::new());

    drag(&mut harness, "c", ("b cropped", 0.5), true);
    assert_eq!(made(&mut harness), ["Merge c"]);
    assert!(harness.state().doc.layers()[2].removed);
}

#[test]
fn an_item_is_picked_and_renamed_in_its_place() {
    let Some(mut harness) = layers() else {
        return;
    };
    harness.get_by_label("c").click();
    harness.run();
    let activated = |action: &ToolAction| matches!(action, ToolAction::SetActiveLayer(2));
    assert!(harness.state().actions.iter().any(activated));

    // The field has the keyboard without a click; Escape leaves the name.
    let field = |harness: &Harness<'_, App>| {
        let field = harness.query_by_role(egui::accesskit::Role::TextInput)?;
        Some(field.accesskit_node().is_focused())
    };
    for (key, renamed) in [(egui::Key::Escape, false), (egui::Key::Enter, true)] {
        assert_eq!(field(&harness), None);
        open_menu(&mut harness, "c");
        harness.get_by_label("Rename").click();
        harness.run();
        assert_eq!(field(&harness), Some(true));
        harness
            .get_by_role(egui::accesskit::Role::TextInput)
            .type_text("at");
        harness.run();
        harness.key_press(key);
        harness.run();
        let expected: &[&str] = if renamed { &["Rename Layer"] } else { &[] };
        assert_eq!(made(&mut harness), expected);
    }
    assert_eq!(field(&harness), None);
    let name = harness.state().doc.layers()[2].name.clone();
    assert!(name.contains("at"), "{name}");
}

/// On its own, as egui takes a double click soon after another click for a
/// triple one.
#[test]
fn an_item_double_clicked_is_renamed() {
    let Some(mut harness) = layers() else {
        return;
    };
    for _ in 0..2 {
        assert!(
            harness
                .query_by_role(egui::accesskit::Role::TextInput)
                .is_none()
        );
        harness.get_by_label("c").click();
        harness.run();
    }
    harness.get_by_role(egui::accesskit::Role::TextInput);
}

#[test]
fn a_line_has_an_eye_and_a_branch_folds() {
    let Some(mut harness) = layers() else {
        return;
    };
    let eyes: Vec<_> = harness.get_all_by_label("Visible").collect();
    assert_eq!(eyes.len(), 3);
    eyes[1].click();
    drop(eyes);
    harness.run();
    assert_eq!(made(&mut harness), ["Hide c"]);
    assert!(!harness.state().doc.layers()[2].visible);

    // b's crop volume is under it; c has nothing under it, so no arrow, and
    // its line starts where b's does.
    let (b, c) = (
        harness.get_by_label("b cropped").rect(),
        harness.get_by_label("c").rect(),
    );
    assert!((b.left() - c.left()).abs() < 0.5, "{b} {c}");
    assert!((b.right() - c.right()).abs() < 0.5, "{b} {c}");
    let volume = harness.get_by_label("Crop box 1").rect();
    assert!(volume.top() >= b.bottom() - 0.5, "{volume} {b}");
    assert!(volume.bottom() <= c.top() + 0.5, "{volume} {c}");
    let eye = harness.get_all_by_label("Visible").next().unwrap().rect();
    let arrow = egui::pos2(eye.left() - 9.0, eye.center().y);
    harness.drag_at(arrow);
    harness.drop_at(arrow);
    harness.run();
    assert!(harness.query_by_label("Crop box 1").is_none(), "folded");
}

/// The Layers panel on a scene of 41 layers, in a short page the app scrolls.
/// The last one down is of meshes, and active.
fn long_list() -> Option<Harness<'static, App>> {
    let mut app = App::new(load(limits())?, "Layers (Example)");
    app.doc = super::mesh_faces::with_faces();
    for k in 0..40 {
        let cloud = SplatCloud::with_capacity(0, 0);
        let layer = gw_plugin_api::gw_core::Layer::new(format!("layer {k}"));
        app.doc
            .add_layer(layer, cloud, SplatState::default(), k + 2);
    }
    app.doc.set_active_layer(1);
    let page = |ui: &mut egui::Ui, app: &mut App| {
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| app.draw(ui));
    };
    let size = egui::vec2(300.0, 260.0);
    let mut harness = Harness::builder().with_size(size).build_ui_state(page, app);
    harness.run();
    Some(harness)
}

/// Whether `label` is in the page.
fn shows(harness: &Harness<'_, App>, label: &str) -> bool {
    let page = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 260.0));
    let label = harness.query_by_label(label);
    label.is_some_and(|label| page.contains_rect(label.rect()))
}

fn wheel(harness: &mut Harness<'_, App>, points: f32) {
    harness.hover_at(egui::pos2(100.0, 60.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, points),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    });
    // Scrolled smoothly.
    harness.run_steps(30);
}

#[test]
fn a_footer_stays_in_sight_as_the_list_scrolls() {
    let Some(mut harness) = long_list() else {
        return;
    };
    let footer = |harness: &Harness<'_, App>| {
        assert!(shows(harness, "Active: Faces") && shows(harness, "Opacity"));
        harness.get_by_label("Active: Faces").rect()
    };
    let before = footer(&harness);
    // The active layer, at the bottom, was scrolled to.
    assert!(shows(&harness, "Faces") && !shows(&harness, "layer 39"));
    wheel(&mut harness, 5000.0);
    assert!(!shows(&harness, "Faces") && shows(&harness, "layer 39"));
    assert_eq!(footer(&harness), before);
}

#[test]
fn an_object_made_active_elsewhere_is_unfolded_and_scrolled_to() {
    let Some(mut harness) = long_list() else {
        return;
    };
    let fold = |harness: &mut Harness<'_, App>| {
        wheel(harness, 5000.0);
        let group = harness.get_by_label("Splats").rect();
        let arrow = egui::pos2(group.left() - 9.0, group.center().y);
        harness.drag_at(arrow);
        harness.drop_at(arrow);
        harness.run_steps(30);
    };
    fold(&mut harness);
    assert!(harness.query_by_label("layer 3").is_none());
    harness.state_mut().doc.set_active_layer(5);
    harness.run_steps(30);
    assert!(shows(&harness, "layer 3"));

    // Brought into view, not kept there: it can be folded away again.
    fold(&mut harness);
    assert!(harness.query_by_label("layer 3").is_none());
}

#[test]
fn a_crop_volume_is_turned_off_and_on() {
    let Some(mut harness) = layers() else {
        return;
    };
    let enabled = |harness: &Harness<'_, App>| {
        let crop = harness.state().doc.layers()[1].crop.clone();
        crop.expect("still there").volumes[0].enabled
    };
    for (on, name) in [(false, "Crop Volume Off"), (true, "Crop Volume On")] {
        harness.get_by_label("On").click();
        harness.run();
        assert_eq!(made(&mut harness), [name]);
        assert_eq!(enabled(&harness), on);
    }
}

/// Menus and branches a view can't have.
#[test]
fn bad_menus_and_branches_are_turned_away() {
    let widget = |id: &str, kind| Widget {
        id: id.into(),
        label: String::new(),
        hint: None,
        enabled: true,
        reset: None,
        menu: gw_plugin_wasm::WidgetMenu::None,
        kind,
    };
    let item = |id| widget(id, WidgetKind::Item(Item::default()));
    let menu = |of| widget("", WidgetKind::Menu(of));
    let button = |id| widget(id, WidgetKind::Button(None));
    let submenu = || widget("sub", WidgetKind::Collapsing(false));
    let text = || widget("", WidgetKind::Text);
    let branch = || {
        widget(
            "branch",
            WidgetKind::Branch(gw_plugin_wasm::Branch {
                fold: gw_plugin_wasm::Fold::Open,
                unwritten: false,
            }),
        )
    };
    let end = || widget("", WidgetKind::End);

    let good = [
        item("a"),
        menu(0),
        button("b"),
        submenu(),
        item("c"),
        end(),
        end(),
    ];
    assert_eq!(check(&good), Ok(()));
    let bad = |widgets: &[Widget], why: &str| {
        let said = check(widgets).unwrap_err();
        assert!(said.contains(why), "{said}");
    };
    bad(&[text(), menu(0), end()], "something else than an item");
    bad(&[menu(3), end()], "something else than an item");
    bad(
        &[item("a"), menu(0), end(), menu(0), end()],
        "two menus of widget \"a\"",
    );
    bad(
        &[
            item("a"),
            menu(0),
            widget("b", WidgetKind::Color((0.0, 0.0, 0.0))),
            end(),
        ],
        "can't be in a menu",
    );
    bad(
        &[item("a"), menu(0), menu(0), end(), end()],
        "can't be in a menu",
    );
    bad(
        &[item("a"), menu(0), button("a"), end()],
        "two widgets named a",
    );
    bad(&[item("a"), menu(0)], "without an `end`");
    assert_eq!(check(&[branch(), text(), end()]), Ok(()));
    bad(&[branch(), end()], "branch branch without a line");
}
