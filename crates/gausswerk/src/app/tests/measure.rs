//! Measure, Level and Align: measurements and their objects, the scene's
//! scale and units, levelling and aligning.

use gw_plugin_api::ActiveObject;

use super::*;

#[test]
fn level_scene_turns_a_tilted_floor_level_and_undo_restores_it() {
    // The grid, laid flat (square to −Y, the default up), then tilted 10°
    // toward the camera, which is level with it: seen from above, as a floor
    // is, so its up side is the camera's.
    let tilt = glam::Quat::from_rotation_x(-10f32.to_radians())
        * glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        *p = (tilt * glam::Vec3::from(*p)).to_array();
    }
    let mut harness = or_skip!(harness_with(cloud));
    // World heights of the splats along the up axis, and how much they vary.
    let spread = |harness: &Harness<'_, GausswerkApp>| {
        let d = doc(harness);
        let m = d.layer_matrix(0);
        let heights: Vec<f32> = d
            .splats()
            .positions
            .iter()
            .map(|p| m.transform_point3((*p).into()).y)
            .collect();
        let (lo, hi) = heights
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &h| {
                (lo.min(h), hi.max(h))
            });
        hi - lo
    };
    assert!(spread(&harness) > 0.3);

    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    pick_tool(&mut harness, "Level");
    scroll_into_view(&mut harness, |h| h.get_by_label("Floor at height 0"));
    harness.get_by_label("Floor at height 0").click();
    harness.step();
    harness.step();
    harness.get_by_label("The selection: turns by 10.00°");
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    harness.step();
    assert!(spread(&harness) < 1e-3, "{}", spread(&harness));
    let t = doc(&harness).layers()[0].transform;
    assert!(t.translation.y.abs() < 1e-4, "{}", t.translation);

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

/// Clicks the Measure tool's Set length, scrolled into view first: the
/// options bar scrolls when it's too narrow for them all.
fn click_set_length(harness: &mut Harness<'_, GausswerkApp>) {
    scroll_into_view(harness, |h| h.get_by_label("Set length"));
    harness.get_by_label("Set length").click();
}

#[test]
fn measure_and_set_length_scale_the_scene() {
    let mut harness = or_skip!(harness());
    key(&mut harness, Key::U, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Measure")
    );
    // Half a unit across the grid, which the user says is 1 m.
    let a = screen_pos(&harness, glam::Vec3::new(-0.25, 0.0, 0.0));
    let b = screen_pos(&harness, glam::Vec3::new(0.25, 0.0, 0.0));
    click_and_pick(&mut harness, a, Modifiers::NONE);
    click_and_pick(&mut harness, b, Modifiers::NONE);
    // The segment's parts along the axes.
    harness.get_by_label_contains("ΔX 0.5");
    // Ctrl+Z takes back the last point, and the document is left alone.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    settle_plugins(&mut harness);
    assert!(harness.query_by_label_contains("ΔX 0.5").is_none());
    click_and_pick(&mut harness, b, Modifiers::NONE);
    harness.get_by_label_contains("ΔX 0.5");
    click_set_length(&mut harness);
    settle_plugins(&mut harness);

    let d = doc(&harness);
    assert_eq!(d.units_per_meter(), Some(1.0));
    let t = d.layers()[0].transform;
    assert!(
        (t.scale - glam::Vec3::splat(2.0)).abs().max_element() < 0.04,
        "{}",
        t.scale
    );
    // About the measurement's middle, the origin.
    assert!(t.translation.length() < 0.02, "{}", t.translation);
    harness.get_by_label_contains("Scaled the scene by");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).units_per_meter(), None);
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

/// Measures between two points of the grid, half a unit apart along X, and keeps
/// it; returns where the second is on the screen.
fn keep_distance(harness: &mut Harness<'_, GausswerkApp>) -> Pos2 {
    key(harness, Key::U, Modifiers::NONE);
    let [a, b] = [-0.25, 0.25].map(|x| screen_pos(harness, glam::Vec3::new(x, 0.0, 0.0)));
    click_and_pick(harness, a, Modifiers::NONE);
    click_and_pick(harness, b, Modifiers::NONE);
    scroll_into_view(harness, |h| h.get_by_label("Keep"));
    harness.get_by_label("Keep").click();
    settle_plugins(harness);
    b
}

/// A kept measurement's point is moved by its numbers too, as one edit.
#[test]
fn a_kept_measurements_points_are_numbers_to_edit() {
    let mut harness = or_skip!(harness());
    keep_distance(&mut harness);
    let kept = doc(&harness).measurements().to_vec();
    scroll_into_view(&mut harness, |h| h.get_by_label("Point 1 Y"));
    let field = harness.get_by_label("Point 1 Y").rect().center();
    drag(&mut harness, field, field + egui::vec2(60.0, 0.0));
    settle_plugins(&mut harness);
    let was = kept[0].points();
    let now = doc(&harness).measurements()[0].points();
    assert!(now[0].y > was[0].y + 0.2, "{now:?}");
    assert_eq!(now[..], [was[0].with_y(now[0].y), was[1]]);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).measurements(), kept);
}

/// Keep makes the tool's measurement an object: listed, active, with its
/// section; its points drag along the surface, and it's deleted from its
/// menu.
#[test]
fn a_kept_measurement_is_an_object_with_handles() {
    let mut harness = or_skip!(harness());
    let b = keep_distance(&mut harness);
    let kept = doc(&harness).measurements().to_vec();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].name, "Distance 1");
    assert!(
        (kept[0].length() - 0.5).abs() < 0.02,
        "{}",
        kept[0].length()
    );
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Measurement(0))
    );
    // Its row and its header, and its section with the points.
    assert_eq!(harness.query_all_by_label_contains("Distance 1").count(), 2);
    harness.get_by_label_contains("Distance · 0.5");
    harness.get_by_label("Point 2");
    shot(&mut harness, "kept_measurement");
    // The tool starts a new measurement.
    assert!(harness.query_by_label_contains("ΔX 0.5").is_none());

    // Dragging the second point moves it along the grid.
    let c = screen_pos(&harness, glam::Vec3::new(0.25, 0.5, 0.0));
    press_and_move(&mut harness, b, c);
    wait_for_picks(&mut harness);
    // What shows of the step that lets go is the measurement as moved.
    harness.event(egui::Event::PointerButton {
        pos: c,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    settle_plugins(&mut harness);
    assert!(harness.query_by_label_contains("Distance · 0.5").is_none());
    harness.get_by_label_contains("Distance · 0.7");
    let moved = doc(&harness).measurements()[0].points();
    assert!(
        moved[1].abs_diff_eq(glam::Vec3::new(0.25, 0.5, 0.0), 0.03),
        "{}",
        moved[1]
    );
    assert!(moved[0].abs_diff_eq(kept[0].points()[0], 1e-6));
    // The tool made no new point of its own.
    assert!(harness.query_by_label_contains("ΔX").is_none());
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).measurements(), kept);

    // Selecting splats hands the active object to the layer they're in.
    rail_pick(&mut harness, "Box Select (Q)");
    harness.step();
    let view = harness.state().viewport.rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x - 40.0, view.center().y - 40.0),
    );
    assert!(selected(&harness) > 0);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Layer(0))
    );
    // Picking the measurement clears the selection, as picking a part does.
    harness.get_by_label_contains("Distance 1").click();
    harness.run_steps(2);
    assert_eq!(selected(&harness), 0);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Measurement(0))
    );
    // Move has no gizmo for it, and leaves the layer alone.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    harness.get_by_label_contains("A measurement isn't moved");
    let center = pivot(&mut harness);
    let center = screen_pos(&harness, center);
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-110.0, 0.0),
    );
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Measurement(0))
    );

    // Hidden from its eye, deleted from its menu.
    // (The layer's eye comes first.)
    let eye = harness
        .query_all_by_label("Visible")
        .last()
        .expect("an eye");
    eye.click();
    harness.run_steps(2);
    assert!(!doc(&harness).measurements()[0].visible);
    // Its row comes before its header.
    let row = harness
        .query_all_by_label_contains("Distance 1")
        .next()
        .expect("a row");
    row.click_secondary();
    harness.run_steps(2);
    harness.get_by_label("Delete").click();
    harness.run_steps(2);
    assert!(doc(&harness).measurements().is_empty());
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Measurement(0))
    );
    // Gone from the document, the active object falls back to the layer.
    assert_eq!(
        harness.state().session.active_object(),
        Some(ActiveObject::Layer(0))
    );
}

#[test]
fn measure_from_plane_is_square_to_the_surface() {
    // The grid with its right part raised 0.3 towards the camera: a step.
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        if p[0] > 0.2 {
            p[2] = 0.3;
        }
    }
    let mut harness = or_skip!(harness_with(cloud));
    key(&mut harness, Key::U, Modifiers::NONE);
    let mode = egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::ComboBox)
        .value("Distance");
    harness.get(mode).click();
    harness.run_steps(2);
    harness.get_by_label("From plane").click();
    settle_plugins(&mut harness);
    // The plane from the lower part, then a point up on the step, off to
    // the side: only the height counts.
    let low = screen_pos(&harness, glam::Vec3::new(-0.5, -0.2, 0.0));
    let high = screen_pos(&harness, glam::Vec3::new(0.6, 0.4, 0.3));
    click_and_pick(&mut harness, low, Modifiers::NONE);
    harness.get_by_label_contains("Plane fitted to");
    click_and_pick(&mut harness, high, Modifiers::NONE);
    harness.step();
    harness.get_by_label_contains("Last distance: 0.3000 units (0.0° off parallel)");
    shot(&mut harness, "measure_from_plane");

    // Set length scales the scene so the height is 1 m.
    click_set_length(&mut harness);
    settle_plugins(&mut harness);
    let t = doc(&harness).layers()[0].transform;
    assert!((t.scale.x - 1.0 / 0.3).abs() < 0.01, "{}", t.scale);
    // (The bar shows what the tool worked out the frame before.)
    harness.step();
    harness.get_by_label_contains("Last distance: 1.000 m");

    // Kept, it's the plane and the point, scaled with the scene.
    harness.get_by_label("Keep").click();
    settle_plugins(&mut harness);
    let kept = &doc(&harness).measurements()[0];
    assert_eq!(kept.name, "From plane 1");
    assert!(matches!(
        kept.kind,
        gw_core::measure::MeasureKind::FromPlane { .. }
    ));
    assert!((kept.length() - 1.0).abs() < 0.01, "{}", kept.length());
}

/// The Scene's Units section says what a unit is, and clears it.
#[test]
fn the_units_section_shows_and_clears_the_scale() {
    let mut harness = or_skip!(harness());
    open_panel(&mut harness, "Units");
    harness.get_by_label("Not set");
    let set = Edit::SetUnits {
        per_meter: Some(2.0),
    };
    // The section's reset, then the value's own.
    for reset in ["Reset Units section", "Reset Units per meter"] {
        make_edit(&mut harness, "Set Units", set.clone());
        settle_plugins(&mut harness);
        harness.get_by_label("1 unit = 50.0 cm");
        harness.get_by_label(reset).click();
        settle_plugins(&mut harness);
        assert_eq!(doc(&harness).units_per_meter(), None, "{reset}");
        harness.get_by_label("Not set");
    }
}

#[test]
fn walk_scale_is_recorded_in_the_document() {
    let mut harness = or_skip!(harness());
    // As if the wheel had scaled the player during a walk that has ended.
    harness.state_mut().walk.settings.units_per_meter = 0.5;
    harness.state_mut().walk.rescaled = true;
    harness.step();
    assert_eq!(doc(&harness).units_per_meter(), Some(0.5));
    assert!(!harness.state().walk.rescaled);

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).units_per_meter(), None);
}

#[test]
fn measure_hover_keeps_up_with_a_moving_cursor() {
    let mut harness = or_skip!(harness());
    key(&mut harness, Key::U, Modifiers::NONE);
    // One move per frame: the tool asks again only once the last pick has
    // answered, so picks keep finishing during the sweep and none waits
    // (a waiting one would be replaced, and its answer lost).
    let mut started = 0;
    let mut last = None;
    for k in 0..30 {
        let world = glam::Vec3::new(-0.6 + 0.04 * k as f32, 0.1, 0.0);
        harness.event(Event::PointerMoved(screen_pos(&harness, world)));
        harness.step();
        let app = harness.state();
        assert!(
            app.picking.queued.is_none(),
            "frame {k}: a hover pick waits"
        );
        let ndc = app.picking.pending.as_ref().map(|p| p.ndc);
        started += usize::from(ndc.is_some() && ndc != last);
        last = ndc;
    }
    assert!(started >= 5, "{started} picks during the sweep");
}

#[test]
fn level_tool_levels_the_plane_through_clicked_points() {
    // The grid, laid flat (square to −Y, the default up), then tilted 10°
    // toward the camera, which is level with it: seen from above, as a floor
    // is, so its up side is the camera's.
    let tilt = glam::Quat::from_rotation_x(-10f32.to_radians())
        * glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        *p = (tilt * glam::Vec3::from(*p)).to_array();
    }
    let mut harness = or_skip!(harness_with(cloud));
    rail_pick(&mut harness, "Level");
    harness.step();
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Level")
    );
    for (x, z) in [(-0.5, -0.5), (0.5, -0.4), (0.0, 0.5)] {
        let at = screen_pos(&harness, tilt * glam::Vec3::new(x, z, 0.0));
        click_and_pick(&mut harness, at, Modifiers::NONE);
    }
    // Its button, in the command panel: levelling, it goes back to the
    // tool before.
    harness.get_by_label("Level Enter").click();
    harness.run_steps(2);
    assert_ne!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Level")
    );
    // Every splat is now at one height along up (−Y).
    let d = doc(&harness);
    let m = d.layer_matrix(0);
    let heights: Vec<f32> = d
        .splats()
        .positions
        .iter()
        .map(|p| m.transform_point3((*p).into()).y)
        .collect();
    let spread = heights.iter().copied().fold(f32::NEG_INFINITY, f32::max)
        - heights.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(spread < 0.02, "{spread}");
    harness.get_by_label_contains("turned by 10.");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

#[test]
fn level_tool_wall_mode_squares_a_wall_to_an_axis() {
    // The grid stands upright (square to Z; up is −Y), turned 20° about up.
    let turn = glam::Quat::from_rotation_y(20f32.to_radians());
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        *p = (turn * glam::Vec3::from(*p)).to_array();
    }
    let heights_before: Vec<f32> = cloud.positions.iter().map(|p| p[1]).collect();
    let mut harness = or_skip!(harness_with(cloud));
    rail_pick(&mut harness, "Level");
    harness.step();
    // The options bar shows the new tool's options from the next frame.
    harness.run_steps(2);
    let mode = egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::ComboBox)
        .value("Floor");
    harness.get(mode).click();
    harness.run_steps(2);
    harness.get_by_label("Wall").click();
    harness.step();
    for (x, y) in [(-0.5, -0.5), (0.5, -0.4), (0.0, 0.5)] {
        let at = screen_pos(&harness, turn * glam::Vec3::new(x, y, 0.0));
        click_and_pick(&mut harness, at, Modifiers::NONE);
    }
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    // Every splat is now at one depth along Z, the nearest axis, and at the
    // height it had: the scene turned about up only.
    let d = doc(&harness);
    let m = d.layer_matrix(0);
    let moved: Vec<glam::Vec3> = d
        .splats()
        .positions
        .iter()
        .map(|p| m.transform_point3((*p).into()))
        .collect();
    let depths = moved.iter().map(|p| p.z);
    let spread =
        depths.clone().fold(f32::NEG_INFINITY, f32::max) - depths.fold(f32::INFINITY, f32::min);
    assert!(spread < 0.02, "{spread}");
    for (p, h) in moved.iter().zip(&heights_before) {
        assert!((p.y - h).abs() < 1e-3, "{} vs {h}", p.y);
    }
    harness.get_by_label_contains("turned by 20.");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

#[test]
fn align_tool_fits_a_layer_to_point_pairs() {
    let mut harness = or_skip!(harness());
    // A copy of the grid, turned, shrunk and moved towards the camera, so
    // it covers the middle of the original (the reference).
    let misplaced = gw_core::Trs {
        translation: glam::Vec3::new(0.1, 0.05, 0.3),
        rotation: glam::Quat::from_rotation_z(20f32.to_radians()),
        scale: glam::Vec3::splat(0.8),
    };
    let add = Edit::AddLayer {
        name: "copy".into(),
        content: NewLayer::Splats(grid_cloud()),
        settings: Vec::new(),
        select: false,
    };
    make_edit(&mut harness, "Add", add);
    assert_eq!(doc(&harness).active_layer(), 1);
    let change = LayerChange::Transform(misplaced);
    make_edit(&mut harness, "Move", Edit::ChangeLayer { layer: 1, change });
    // Backed off, so the points are clear of the command panel at the
    // lower left.
    harness.state_mut().camera.distance *= 1.6;
    harness.step();

    rail_pick(&mut harness, "Align");
    harness.step();
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Align")
    );
    // The copy hides the reference under it: show one side at a time.
    // (The options bar shows the tool from the next frame.)
    harness.step();
    harness.get_by_label("Isolate").click();
    harness.step();
    let world = |p: glam::Vec3| misplaced.matrix().transform_point3(p);
    let local = [(-0.5, -0.5), (0.5, -0.4), (0.0, 0.5), (0.4, 0.4)]
        .map(|(x, y)| glam::Vec3::new(x, y, 0.0));
    // The last reference point misses at first, and is dragged into place.
    let off = glam::Vec3::new(0.15, -0.1, 0.0);
    for (i, p) in local.into_iter().enumerate() {
        let on_subject = screen_pos(&harness, world(p));
        click_and_pick(&mut harness, on_subject, Modifiers::NONE);
        let miss = if i == local.len() - 1 {
            off
        } else {
            glam::Vec3::ZERO
        };
        let on_reference = screen_pos(&harness, p + miss);
        click_and_pick(&mut harness, on_reference, Modifiers::NONE);
    }
    let (from, to) = (
        screen_pos(&harness, local[3] + off),
        screen_pos(&harness, local[3]),
    );
    press_and_move(&mut harness, from, to);
    wait_for_picks(&mut harness);
    release(&mut harness, to);
    wait_for_picks(&mut harness);
    // A pair that doesn't match, taken out again with Ctrl+click.
    let wrong = screen_pos(&harness, glam::Vec3::new(-0.8, 0.8, 0.0));
    let on_subject = screen_pos(&harness, world(glam::Vec3::new(0.2, -0.1, 0.0)));
    click_and_pick(&mut harness, on_subject, Modifiers::NONE);
    click_and_pick(&mut harness, wrong, Modifiers::NONE);
    set_modifiers(&mut harness, Modifiers::COMMAND);
    click_and_pick(&mut harness, wrong, Modifiers::COMMAND);
    set_modifiers(&mut harness, Modifiers::NONE);
    shot(&mut harness, "align_pairs");
    harness.get_by_label("Preview").click();
    harness.step();
    harness.step();
    shot(&mut harness, "align_preview");
    harness.get_by_label("Preview").click();
    harness.step();

    // Enter is the command panel's Align.
    assert!(harness.query_by_label("Align Enter").is_some());
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.run_steps(2);
    assert!(harness.query_by_label("Align Enter").is_none());
    assert_ne!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Align")
    );
    // The copy is back on the original.
    let t = doc(&harness).layers()[1].transform;
    assert!(t.translation.length() < 0.02, "{}", t.translation);
    assert!(
        t.rotation.angle_between(glam::Quat::IDENTITY) < 1f32.to_radians(),
        "{}",
        t.rotation
    );
    assert!(
        (t.scale - glam::Vec3::ONE).abs().max_element() < 0.02,
        "{}",
        t.scale
    );
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
    harness.get_by_label_contains("Turned by 20.");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[1].transform, misplaced);
}
