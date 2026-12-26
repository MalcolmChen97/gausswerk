//! Panels written as data (`gw_plugin_kit::form`): that they behave as ones
//! drawn with egui, and pictures of them.

use gw_plugin_api::{ActiveObject, icons};
use gw_plugin_kit::form::{self, Fold, Form};
use gw_plugin_kit::widgets::{value_line, xyz_header, xyz_line};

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

/// X, Y and Z written as data are where `xyz_line` has them, and take the same
/// drags and typed numbers in the same frames, down to the ↺.
#[test]
fn an_xyz_answers_in_the_frame_egui_does() {
    const DEFAULT: Vec3 = Vec3::new(1.0, 2.0, 3.0);
    fn with_egui(ui: &mut egui::Ui, v: &mut Vec3) {
        xyz_header(ui, true);
        xyz_line(ui, "Position", (v, Some(DEFAULT)), 0.01, " m");
    }
    fn with_form(ui: &mut egui::Ui, v: &mut Vec3) {
        form::show(ui, |form| {
            let line = form.xyz("Position", (&mut *v, DEFAULT));
            line.unit(" m").headed();
        });
    }
    // Beside its label, and narrow enough to have it above.
    for width in [300.0, 190.0] {
        let build = |panel: fn(&mut egui::Ui, &mut Vec3)| {
            let builder = Harness::builder().with_size(egui::vec2(width, 200.0));
            builder.build_ui_state(panel, DEFAULT)
        };
        let mut panels = [build(with_egui), build(with_form)];
        for panel in &mut panels {
            panel.run_steps(3);
        }
        let input = |panels: &mut [Harness<'_, Vec3>; 2], event: Event| {
            let [a, b] = panels.each_mut().map(|panel| {
                panel.event(event.clone());
                panel.step();
                *panel.state()
            });
            assert_eq!(a, b, "after {event:?}");
            a
        };
        let at = |panels: &[Harness<'_, Vec3>; 2], label: &str| {
            let [a, b] = panels
                .each_ref()
                .map(|panel| panel.get_by_label(label).rect());
            assert_eq!(a, b, "{label}, {width} wide");
            a.center()
        };
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for axis in ["X", "Y", "Z"] {
            at(&panels, &format!("Position {axis}"));
        }

        let y = at(&panels, "Position Y");
        input(&mut panels, Event::PointerMoved(y));
        input(&mut panels, press(y, true));
        for k in 1..=5 {
            let to = y + egui::vec2(12.0 * k as f32, 0.0);
            input(&mut panels, Event::PointerMoved(to));
        }
        let dragged = input(&mut panels, press(y + egui::vec2(60.0, 0.0), false));
        assert!(
            dragged.y > 2.3 && dragged.with_y(2.0) == DEFAULT,
            "{dragged}"
        );

        // A click has it typed in.
        let z = at(&panels, "Position Z");
        input(&mut panels, Event::PointerMoved(z));
        input(&mut panels, press(z, true));
        input(&mut panels, press(z, false));
        input(&mut panels, Event::Text("7.5".into()));
        let enter = |pressed| Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        input(&mut panels, enter(true));
        let typed = input(&mut panels, enter(false));
        assert_eq!(typed, dragged.with_z(7.5));

        let reset = at(&panels, "Reset Position");
        input(&mut panels, Event::PointerMoved(reset));
        input(&mut panels, press(reset, true));
        assert_eq!(input(&mut panels, press(reset, false)), DEFAULT);
    }
}

/// The same clicks fold and unfold a tree, open a line's menu and pick from it
/// in the same frames whether it's drawn with egui or written as data, though
/// what's folded and closed isn't written.
#[test]
fn a_tree_answers_in_the_frame_egui_does() {
    use egui::collapsing_header::CollapsingState;

    #[derive(Clone, Debug, Default, PartialEq)]
    struct Did {
        picked: usize,
        deleted: usize,
    }
    fn with_egui(ui: &mut egui::Ui, did: &mut Did) {
        let id = ui.make_persistent_id("tree");
        CollapsingState::load_with_default_open(ui.ctx(), id, false)
            .show_header(ui, |ui| ui.label("Group"))
            .body(|ui| {
                let row = ui.selectable_label(false, "line");
                did.picked += usize::from(row.clicked());
                row.context_menu(|ui| {
                    did.deleted += usize::from(ui.button("Delete").clicked());
                });
            });
    }
    fn with_form(ui: &mut egui::Ui, did: &mut Did) {
        form::show(ui, |form| {
            let group = |form: &mut Form| {
                form.dim("Group");
            };
            form.branch(Fold::Closed, group, |form| {
                let row = form.item("line", false).menu(|form| {
                    did.deleted += usize::from(form.button("Delete").clicked());
                });
                did.picked += usize::from(row.clicked());
            });
        });
    }
    let build = |panel: fn(&mut egui::Ui, &mut Did)| {
        let builder = Harness::builder().with_size(egui::vec2(300.0, 200.0));
        let mut panel = builder.build_ui_state(panel, Did::default());
        panel.run_steps(3);
        panel
    };
    let mut panels = [build(with_egui), build(with_form)];
    let click =
        |panels: &mut [Harness<'_, Did>; 2], button, find: fn(&Harness<'_, Did>) -> Pos2| {
            for pressed in [true, false] {
                let seen = panels.each_mut().map(|panel| {
                    let pos = find(panel);
                    panel.event(Event::PointerMoved(pos));
                    panel.event(Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                    panel.step();
                    let menu = panel.query_by_label("Delete").is_some();
                    (panel.state().clone(), menu)
                });
                assert_eq!(seen[0], seen[1], "pressed: {pressed}");
            }
            for panel in panels {
                panel.run_steps(20);
            }
        };
    let arrow = |h: &Harness<'_, Did>| {
        let label = h.get_by_label("Group").rect();
        egui::pos2(label.left() - 12.0, label.center().y)
    };
    let line =
        |h: &Harness<'_, Did>| h.get_by_label("line").rect().left_center() + egui::vec2(5.0, 0.0);
    let delete = |h: &Harness<'_, Did>| h.get_by_label("Delete").rect().center();
    assert!(panels.iter().all(|h| h.query_by_label("line").is_none()));
    click(&mut panels, PointerButton::Primary, arrow);
    click(&mut panels, PointerButton::Primary, line);
    click(&mut panels, PointerButton::Secondary, line);
    click(&mut panels, PointerButton::Primary, delete);
    let did = Did {
        picked: 1,
        deleted: 1,
    };
    assert!(panels.iter().all(|h| *h.state() == did));
    assert!(panels.iter().all(|h| h.query_by_label("Delete").is_none()));
    click(&mut panels, PointerButton::Primary, arrow);
    assert!(panels.iter().all(|h| h.query_by_label("line").is_none()));
}

/// Pictures of the Layers panel with a row of every kind, a node active, and
/// of a row's menu, a name being typed and a layer being dragged.
#[test]
fn layers_drawn_from_data_shots() {
    let mut harness = or_skip!(harness());
    harness.set_size(egui::vec2(1100.0, 1100.0));
    let mut pair = red_quad(-1.2, -0.2, -0.5, 0.5, 0.5);
    let other = red_quad(0.2, 1.2, -0.5, 0.5, 0.5);
    pair.append(&other, glam::Mat4::IDENTITY, glam::Mat3::IDENTITY, 1.0);
    pair.nodes[0].name = "left".into();
    pair.nodes[1].name = "right".into();
    pair.nodes[0].visible = false;
    for (name, scene) in [("pair.glb", pair.clone()), ("other.glb", pair)] {
        let layer = harness.state().mesh_layer(name, scene);
        harness.state_mut().import_mesh_layer(name.into(), layer);
        harness.step();
    }
    let app = harness.state_mut();
    let volume = |shape, cut| gw_core::crop::CropVolume {
        cut,
        ..gw_core::crop::CropVolume::around(shape, glam::Vec3::NEG_ONE, glam::Vec3::ONE)
    };
    let mut volumes = vec![
        volume(gw_core::crop::CropShape::Box, false),
        volume(gw_core::crop::CropShape::Sphere, true),
    ];
    volumes[1].enabled = false;
    let pose = app.camera.pose();
    let points = vec![glam::Vec3::ZERO, glam::Vec3::X];
    let edits = vec![
        Edit::ChangeLayer {
            layer: 0,
            change: LayerChange::Crop(Some(gw_core::crop::Crop { volumes })),
        },
        Edit::ChangeLayer {
            layer: 2,
            change: LayerChange::Visible(false),
        },
        Edit::AddMeasurement {
            measurement: gw_core::measure::Measurement {
                name: "Distance 1".into(),
                visible: true,
                kind: gw_core::measure::MeasureKind::Distance { points },
            },
        },
        Edit::AddView {
            view: gw_core::saved_view::SavedView {
                name: "View 1".into(),
                visible: true,
                pose,
            },
        },
        Edit::AddPath {
            path: gw_core::camera_path::CameraPath {
                name: "Path 1".into(),
                visible: false,
                duration: 5.0,
                keys: vec![gw_core::camera_path::PathKey::new(0.0, pose)],
            },
        },
    ];
    app.edit("Fill", Edit::Batch(edits));
    let active = ActiveObject::Node { layer: 1, node: 1 };
    app.set_active_layer(1);
    app.session.shared.active_object = Some(active);
    harness.run_steps(20);
    shot(&mut harness, "layers_all");

    // A layer's row: the button with its name (its header isn't one).
    let row = |h: &Harness<'_, GausswerkApp>, name: &str| {
        let by = egui_kittest::kittest::By::new()
            .role(egui::accesskit::Role::Button)
            .label_contains(name);
        h.get(by).rect().center()
    };
    let (pair, other) = (row(&harness, "pair"), row(&harness, "other"));
    let away = egui::pos2(500.0, 900.0);
    harness.event(Event::PointerMoved(pair));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: pair,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.step();
    }
    harness.event(Event::PointerMoved(away));
    harness.run_steps(20);
    shot(&mut harness, "layers_menu");
    harness.get_by_label("Rename").click();
    harness.run_steps(20);
    shot(&mut harness, "layers_rename");
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(20);

    harness.event(Event::PointerMoved(other));
    harness.step();
    harness.event(Event::PointerButton {
        pos: other,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    for k in 1..=4 {
        let at = other.lerp(pair, k as f32 / 4.0);
        harness.event(Event::PointerMoved(at));
        harness.step();
    }
    harness.run_steps(20);
    shot(&mut harness, "layers_drag");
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
