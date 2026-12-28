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

/// A value of the document's dragged in a section shows in the viewport, for as
/// long as it's held, and is one undo step once it's let go; one typed in, once
/// the field is left.
#[test]
fn a_section_previews_what_is_held_and_edits_once() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1100.0, 900.0));
    open_panel(&mut harness, "Look");
    harness.run_steps(5);
    let state = |h: &Harness<'_, GausswerkApp>| {
        let session = &h.state().session;
        let adjust = session.document().expect("open").layers()[0].adjust;
        (adjust.brightness, session.history().done_names().count())
    };
    let view = harness.state().viewport.rect.center();
    let lit = pixel_at(&mut harness, view);
    let (before, steps) = state(&harness);

    // The slider's track, which has no name of its own: from its line's.
    let line = harness.get_by_label("Brightness").rect();
    let hue = harness.get_by_label("Hue").rect();
    let track = |x: f32| egui::pos2(hue.left() + x, line.center().y);
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let from = track(130.0);
    harness.event(Event::PointerMoved(from));
    harness.step();
    harness.event(press(from, true));
    harness.step();
    for x in [120.0, 110.0, 100.0] {
        harness.event(Event::PointerMoved(track(x)));
        harness.step();
        assert_eq!(state(&harness), (before, steps));
    }
    // Held still, it shows all the same.
    for _ in 0..3 {
        harness.step();
        assert_eq!(state(&harness), (before, steps));
        let dark = pixel_at(&mut harness, view);
        assert!(dark[0] + 20 < lit[0], "{dark:?}, {lit:?} before");
    }
    shot(&mut harness, "section_held");
    harness.event(press(track(100.0), false));
    harness.run_steps(3);
    let (dragged, after) = state(&harness);
    assert!(dragged < before && after == steps + 1, "{dragged}, {after}");

    // The first number in Brightness's line is typed over.
    let number = |h: &Harness<'_, GausswerkApp>| {
        let numbers = h.get_all_by_role(egui::accesskit::Role::SpinButton);
        let on_line = |r: &egui::Rect| (r.center().y - line.center().y).abs() < 4.0;
        let mut rects = numbers.map(|n| n.rect()).filter(on_line);
        rects.next().expect("a number").center()
    };
    let at = number(&harness);
    click_with(&mut harness, PointerButton::Primary, at, Modifiers::NONE);
    for typed in ["1", ".", "5"] {
        harness.event(Event::Text(typed.into()));
        harness.run_steps(2);
        assert_eq!(state(&harness), (dragged, steps + 1), "after {typed:?}");
    }
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.run_steps(3);
    assert_eq!(state(&harness), (1.5, steps + 2));
    harness.get_by_label("Reset Brightness").click();
    harness.run_steps(3);
    assert_eq!(state(&harness), (1.0, steps + 3));
    let name = harness.state().session.history().undo_name();
    assert_eq!(name, Some("Adjust Layer Color"));
}

/// Pictures of a layer's Look and Light, at their defaults and off them, and of
/// a toggle's tooltip on a row.
#[test]
fn layer_sections_drawn_from_data_shots() {
    let mut harness = or_skip!(harness_with(grid_cloud()));
    harness.set_size(egui::vec2(1100.0, 900.0));
    for (panel, name) in [("Look", "look"), ("Light", "light")] {
        open_panel(&mut harness, panel);
        harness.run_steps(20);
        shot(&mut harness, &format!("section_{name}"));
    }
    let mut lighting = harness
        .state()
        .session
        .document()
        .expect("open")
        .lighting()
        .clone();
    lighting.relight = true;
    let adjust = gw_core::ColorAdjust {
        hue_deg: 30.0,
        brightness: 1.5,
        ..gw_core::ColorAdjust::IDENTITY
    };
    let changes = [
        LayerChange::Adjust(adjust),
        LayerChange::CapturedLight(2.0),
        LayerChange::LightBaked(true),
        LayerChange::ContactShadows(gw_core::ContactShadowSettings {
            receives: false,
            captured: false,
            ..Default::default()
        }),
    ];
    let mut edits = vec![Edit::SetLighting { lighting }];
    edits.extend(changes.map(|change| Edit::ChangeLayer { layer: 0, change }));
    harness.state_mut().edit("Fill", Edit::Batch(edits));
    for (panel, name) in [("Look", "look"), ("Light", "light")] {
        open_panel(&mut harness, panel);
        harness.run_steps(20);
        shot(&mut harness, &format!("section_{name}_changed"));
    }
    let toggle = harness.get_by_label("Receives shadows").rect().center();
    harness.event(Event::PointerMoved(toggle));
    harness.run_steps(60);
    shot(&mut harness, "section_light_tooltip");
}

/// Pictures of the sections with X, Y and Z lines: a layer's, a selection's, a
/// mesh node's, a crop volume's and a view's.
#[test]
fn placement_drawn_from_data_shots() {
    let mut harness = or_skip!(harness());
    harness.set_size(egui::vec2(1100.0, 900.0));
    let picture = |harness: &mut Harness<'_, GausswerkApp>, panel: &str, name: &str| {
        open_panel(harness, panel);
        harness.event(Event::PointerMoved(egui::pos2(500.0, 880.0)));
        harness.run_steps(20);
        shot(harness, &format!("placement_{name}"));
    };
    picture(&mut harness, "Placement", "layer");
    let transform = gw_core::Trs {
        translation: glam::Vec3::new(0.3, -1.25, 2.0),
        rotation: glam::Quat::from_euler(glam::EulerRot::XYZ, 0.2, 0.5, 0.1),
        scale: glam::Vec3::splat(1.3),
    };
    let volume = gw_core::crop::CropVolume::around(
        gw_core::crop::CropShape::Box,
        glam::Vec3::NEG_ONE,
        glam::Vec3::ONE,
    );
    let volumes = vec![volume];
    let view = gw_core::saved_view::SavedView {
        name: "View 1".into(),
        visible: true,
        pose: harness.state().camera.pose(),
    };
    let edits = vec![
        Edit::ChangeLayer {
            layer: 0,
            change: LayerChange::Transform(transform),
        },
        Edit::ChangeLayer {
            layer: 0,
            change: LayerChange::Crop(Some(gw_core::crop::Crop { volumes })),
        },
        Edit::AddView { view },
    ];
    harness.state_mut().edit("Fill", Edit::Batch(edits));
    picture(&mut harness, "Placement", "layer_changed");

    // Scale X held, with all three going along.
    harness
        .state_mut()
        .session
        .shared
        .transform_settings
        .uniform_scale = true;
    harness.run_steps(2);
    let field = harness.get_by_label("Scale X").rect().center();
    let press = |pressed| Event::PointerButton {
        pos: field,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(Event::PointerMoved(field));
    harness.step();
    harness.event(press(true));
    harness.step();
    for k in 1..=4 {
        harness.event(Event::PointerMoved(
            field + egui::vec2(15.0 * k as f32, 0.0),
        ));
        harness.step();
    }
    harness.run_steps(10);
    shot(&mut harness, "placement_layer_held");
    harness.event(press(false));
    harness.run_steps(3);

    let splats = Splats::Indices((0..2500).collect());
    let mode = SelectionMode::Set;
    make_edit(&mut harness, "Select", Edit::Select { splats, mode });
    key(&mut harness, Key::W, Modifiers::NONE);
    picture(&mut harness, "Placement", "selection");
    make_edit(&mut harness, "Deselect", Edit::deselect_all());

    let activate = |harness: &mut Harness<'_, GausswerkApp>, object, panel, name| {
        harness.state_mut().session.shared.active_object = Some(object);
        harness.run_steps(3);
        picture(harness, panel, name);
    };
    let volume = ActiveObject::CropVolume {
        layer: 0,
        volume: 0,
    };
    activate(&mut harness, volume, "Volume", "volume");
    activate(&mut harness, ActiveObject::View(0), "Viewpoint", "view");
    let scene = red_quad(-1.2, -0.2, -0.5, 0.5, 0.5);
    let layer = harness.state().mesh_layer("quad.glb", scene);
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.run_steps(3);
    let node = ActiveObject::Node { layer: 1, node: 0 };
    activate(&mut harness, node, "Placement", "node");
}

/// Pictures of the other panels, with what's under Advanced, and of each tool's
/// options.
#[test]
fn every_panel_and_its_options_shots() {
    // Slow, and it checks nothing by itself.
    if std::env::var_os("GAUSSWERK_TEST_SHOTS").is_none() {
        return;
    }
    let mut harness = or_skip!(harness());
    harness.set_size(egui::vec2(1500.0, 1300.0));
    let picture = |harness: &mut Harness<'_, GausswerkApp>, panel: &str, name: &str| {
        open_panel(harness, panel);
        harness.event(Event::PointerMoved(egui::pos2(700.0, 1280.0)));
        harness.run_steps(20);
        if harness.query_all_by_label("Advanced").count() == 1 {
            harness.get_by_label("Advanced").click();
            harness.run_steps(20);
            harness.event(Event::PointerMoved(egui::pos2(700.0, 1280.0)));
            harness.run_steps(5);
        }
        let file = panel.to_lowercase().replace(' ', "_");
        shot(harness, &format!("panel_{file}{name}"));
    };
    for panel in ["Fill Holes", "Mesh from Splats", "Render Image", "Capture"] {
        picture(&mut harness, panel, "");
    }
    let pose = harness.state().camera.pose();
    let mut farther = pose;
    farther.eye *= 1.5;
    let keys = [(0.0, pose), (2.0, farther), (5.0, pose)]
        .map(|(at, pose)| gw_core::camera_path::PathKey::new(at, pose));
    let path = gw_core::camera_path::CameraPath {
        name: "Path 1".into(),
        visible: true,
        duration: 5.0,
        keys: keys.to_vec(),
    };
    harness.state_mut().edit("Fill", Edit::AddPath { path });
    harness.state_mut().session.shared.active_object = Some(ActiveObject::Path(0));
    harness.run_steps(3);
    picture(&mut harness, "Keys", "");
    picture(&mut harness, "Render Video", "");
    harness.state_mut().session.shared.active_object = Some(ActiveObject::Scene);
    harness.run_steps(3);
    let sections = [
        "Environment",
        "Sun",
        "Relight",
        "Contact Shadows",
        "Exposure",
    ];
    for panel in sections {
        picture(&mut harness, panel, "");
    }
    let mut lighting = doc(&harness).lighting().clone();
    lighting.relight = !lighting.relight;
    lighting.sun = !lighting.sun;
    lighting.contact_shadows = !lighting.contact_shadows;
    lighting.sun_intensity += 1.0;
    let edit = Edit::SetLighting { lighting };
    harness.state_mut().edit("Fill", edit);
    for panel in sections {
        picture(&mut harness, panel, "_changed");
    }
    let scene = red_quad(-1.2, -0.2, -0.5, 0.5, 0.5);
    let layer = harness.state().mesh_layer("quad.glb", scene);
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.run_steps(3);
    for panel in ["Splats from Mesh", "Outer Shell", "Bake Lighting"] {
        picture(&mut harness, panel, "");
    }

    harness.state_mut().set_active_layer(0);
    let tools = [
        "Box Select",
        "Brush Select",
        "Lasso Select",
        "Separate",
        "Select Similar",
        "Lattice",
        "Paint",
        "Level",
        "Align",
    ];
    for tool in tools {
        pick_tool(&mut harness, tool);
        harness.run_steps(20);
        let file = tool.to_lowercase().replace(' ', "_");
        shot(&mut harness, &format!("tool_{file}"));
        if harness.query_all_by_label("More options").count() == 1 {
            scroll_into_view(&mut harness, |h| h.get_by_label("More options"));
            harness.get_by_label("More options").click();
            harness.run_steps(10);
            shot(&mut harness, &format!("tool_{file}_more"));
            key(&mut harness, Key::Escape, Modifiers::NONE);
            harness.run_steps(3);
        }
    }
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
