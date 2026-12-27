//! Moving things: the gizmo, the Placement section, the lattice, local axes, soft selection.

use super::*;

#[test]
fn gizmo_moves_whole_cloud_or_selection() {
    let mut harness = or_skip!(harness());
    // Move tool; nothing selected, so the whole cloud moves.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = pivot(&mut harness);
    let center = screen_pos(&harness, center);
    // Grab the X arrow (it points left on screen from this side) and pull it
    // further along. The center would hit the Z axis, which faces the camera.
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-110.0, 0.0),
    );
    shot(&mut harness, "6_moved_cloud");
    let doc = harness.state().session.document().unwrap();
    let moved = doc.layers()[0].transform.translation;
    assert!(
        moved.x > 0.1 && moved.y.abs() < 1e-4 && moved.z.abs() < 1e-4,
        "expected a move along +X: {moved}"
    );
    assert_eq!(
        doc.splats().positions[0],
        [-1.0, -1.0, 0.0],
        "data must not change"
    );

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let doc = harness.state().session.document().unwrap();
    assert_eq!(doc.layers()[0].transform, gw_core::Trs::IDENTITY);

    // Select the left half, then move only that.
    rail_pick(&mut harness, "Box Select (Q)");
    harness.step();
    let view = harness.state().viewport.rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    let selected = selected(&harness);
    assert!(selected > 4000, "selected {selected}");
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = pivot(&mut harness);
    let center = screen_pos(&harness, center);
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-100.0, 0.0),
    );
    shot(&mut harness, "7_moved_selection");
    let doc = harness.state().session.document().unwrap();
    assert_eq!(
        doc.layers()[0].transform,
        gw_core::Trs::IDENTITY,
        "only the selection moves"
    );
    let (moved, kept): (Vec<usize>, Vec<usize>) =
        (0..doc.splats().len()).partition(|&i| doc.states()[i].is_selected());
    let original = grid_cloud();
    // Selected splats moved along +X only.
    for &i in &moved {
        let [x, y, z] = doc.splats().positions[i];
        let [x0, y0, z0] = original.positions[i];
        assert!(x > x0 + 0.05 && y == y0 && z == z0, "splat {i} moved oddly");
    }
    assert!(
        kept.iter()
            .all(|&i| doc.splats().positions[i] == original.positions[i])
    );

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let doc = harness.state().session.document().unwrap();
    for (a, b) in doc.splats().positions.iter().zip(&original.positions) {
        assert!((glam::Vec3::from(*a) - glam::Vec3::from(*b)).length() < 1e-5);
    }
}

#[test]
fn gizmo_scales_whole_cloud() {
    let mut harness = or_skip!(harness());
    key(&mut harness, Key::R, Modifiers::NONE);
    harness.step();
    let center = pivot(&mut harness);
    let center = screen_pos(&harness, center);
    // The outer ring (about 100 px out) scales uniformly; drag it outwards.
    drag(
        &mut harness,
        center + egui::vec2(100.0, 0.0),
        center + egui::vec2(160.0, 0.0),
    );
    shot(&mut harness, "8_scaled_cloud");
    let scale = harness.state().session.document().unwrap().layers()[0]
        .transform
        .scale;
    assert!(
        (scale.x - scale.y).abs() < 1e-4 && (scale.x - 1.0).abs() > 0.05,
        "scale {scale}"
    );
}

fn cloud_scale(harness: &Harness<'_, GausswerkApp>) -> glam::Vec3 {
    harness.state().session.document().unwrap().layers()[0]
        .transform
        .scale
}

#[test]
fn transform_panel_follows_the_gizmo() {
    let mut harness = or_skip!(harness());
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = pivot(&mut harness);
    let center = screen_pos(&harness, center);
    let (a, b) = (
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-110.0, 0.0),
    );
    press_and_move(&mut harness, a, b);
    // Panels show the preview from the previous frame: settle one frame.
    harness.step();
    // Mid-drag the panel shows the gizmo's values, read-only.
    assert!(harness.query_by_label("Gizmo in use…").is_some());
    let preview = harness
        .state()
        .session
        .shared
        .tool_preview
        .expect("gizmo preview");
    shot(&mut harness, "9_panel_follows_gizmo");
    release(&mut harness, b);
    assert!(harness.query_by_label("Gizmo in use…").is_none());
    // The committed transform is what was previewed.
    let committed = harness.state().session.document().unwrap().layers()[0]
        .transform
        .matrix();
    assert!(
        committed.abs_diff_eq(preview, 1e-4),
        "{committed} vs {preview}"
    );
}

#[test]
fn scale_dot_is_uniform_and_axes_are_not() {
    let mut harness = or_skip!(harness());
    key(&mut harness, Key::R, Modifiers::NONE);
    harness.step();
    let center = pivot(&mut harness);
    let center = screen_pos(&harness, center);

    // The center dot: up and right grows uniformly.
    drag(&mut harness, center, center + egui::vec2(30.0, -30.0));
    let s = cloud_scale(&harness);
    assert!(s.x > 1.2 && s.x == s.y && s.y == s.z, "dot scale {s}");
    key(&mut harness, Key::Z, Modifiers::COMMAND);

    // The X handle (pointing left from this side) scales only X, even with
    // the panel's "Uniform scale" on: that setting is for numeric input.
    assert!(
        harness
            .state()
            .session
            .shared
            .transform_settings
            .uniform_scale
    );
    let x_handle = center + egui::vec2(-60.0, 0.0);
    drag(&mut harness, x_handle, x_handle + egui::vec2(-40.0, 0.0));
    let s = cloud_scale(&harness);
    assert!(
        s.x != 1.0 && s.y == 1.0 && s.z == 1.0,
        "single-axis scale {s}"
    );
}

/// The lattice the Lattice tool fits around the selection by default.
fn default_lattice(harness: &Harness<'_, GausswerkApp>) -> gw_core::lattice::Lattice {
    let (min, max) = doc(harness).selection_bounds().expect("a selection");
    gw_core::lattice::Lattice::around(
        min,
        max,
        glam::Quat::IDENTITY,
        [3, 3, 3],
        gw_core::lattice::Interpolation::Smooth,
    )
}

/// Box-picks the row of lattice points at the top of the screen, then drags
/// one of them up. Returns that row's y index in the lattice.
fn bend_top_row(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let lattice = default_lattice(harness);
    let pts: Vec<Pos2> = (0..lattice.points.len())
        .map(|i| screen_pos(harness, lattice.rest_point(i)))
        .collect();
    // The camera's up axis may be -Y, so look at the screen to find the top.
    let row = if pts[lattice.index(0, 0, 1)].y < pts[lattice.index(0, 2, 1)].y {
        0
    } else {
        2
    };
    let top: Vec<Pos2> = (0..pts.len())
        .filter(|&i| lattice.coords(i)[1] == row)
        .map(|i| pts[i])
        .collect();
    let left = top.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let right = top.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let highest = top.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let lowest = top.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    let middle_row = pts[lattice.index(0, 1, 1)].y;
    assert!(middle_row - lowest > 40.0, "rows too close on screen");
    drag(
        harness,
        pos2(left - 20.0, highest - 20.0),
        pos2(right + 20.0, (lowest + middle_row) * 0.5),
    );
    // The left end of the row, far from the gizmo at the row's center.
    let grab = pts[lattice.index(0, row, 1)];
    drag(harness, grab, grab + egui::vec2(0.0, -60.0));
    row
}

/// While a command's preview holds the scene, the selection can't be
/// cleared: making another layer active, which would leave it outside the
/// active layer, and picking the Scene or a part, which clears it, are
/// refused. The active layer and object stay, and a remark says why.
#[test]
fn the_active_layer_stays_while_a_preview_holds_the_selection() {
    let mut harness = or_skip!(harness());
    let mut far = SplatCloud::with_capacity(1, 0);
    far.positions.push([5.0, 5.0, 5.0]);
    far.scales.push([0.05f32.ln(); 3]);
    far.rotations.push([1.0, 0.0, 0.0, 0.0]);
    far.opacities.push(6.0);
    far.sh_dc.push([0.0; 3]);
    let add = Edit::AddLayer {
        name: "Far".into(),
        content: NewLayer::Splats(far),
        settings: Vec::new(),
        select: false,
    };
    make_edit(&mut harness, "Add", add);
    harness.state_mut().set_active_layer(0);
    harness.state_mut().camera.distance *= 1.8;
    key(&mut harness, Key::A, Modifiers::COMMAND);
    let grid = selected(&harness);
    assert!(grid > 0);
    key(&mut harness, Key::T, Modifiers::NONE);
    bend_top_row(&mut harness);
    assert_eq!(harness.state().busy().preview.as_deref(), Some("Lattice"));

    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::SetActiveLayer(1));
    harness.step();
    assert_eq!(doc(&harness).active_layer(), 0);
    assert_eq!(selected(&harness), grid);
    assert_eq!(
        harness.state().toasts.status,
        "Apply or cancel Lattice first."
    );

    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::SetActiveObject(
            gw_plugin_api::ActiveObject::Scene,
        ));
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::SetActiveObject(
            gw_plugin_api::ActiveObject::CropVolume {
                layer: 1,
                volume: 0,
            },
        ));
    harness.step();
    assert_eq!(doc(&harness).active_layer(), 0);
    assert_eq!(selected(&harness), grid);
    let object = harness.state().session.shared.active_object;
    assert!(
        matches!(object, None | Some(gw_plugin_api::ActiveObject::Layer(0))),
        "neither the Scene nor the volume is picked: {object:?}"
    );
}
#[test]
fn lattice_bends_the_selection() {
    let mut harness = or_skip!(harness());
    let original = grid_cloud().positions;
    // Back off, so the whole lattice and the bend stay in view.
    harness.state_mut().camera.distance *= 1.8;
    key(&mut harness, Key::A, Modifiers::COMMAND);
    let start = harness.state_mut().active_tool_name();
    key(&mut harness, Key::T, Modifiers::NONE);
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Lattice")
    );
    let edits = |h: &Harness<'_, GausswerkApp>| h.state().session.history().done_names().count();
    let before = edits(&harness);

    let row = bend_top_row(&mut harness);
    shot(&mut harness, "lattice_bent");
    assert_eq!(
        doc(&harness).splats().positions,
        original,
        "only previewed so far"
    );

    // While the bend shows, nothing else changes the scene: Delete waits.
    assert_eq!(harness.state().busy().preview.as_deref(), Some("Lattice"));
    key(&mut harness, Key::Delete, Modifiers::NONE);
    harness.step();
    assert_eq!(edits(&harness), before);
    assert_eq!(selected(&harness), original.len());

    // Undo steps back inside the tool: applying then does nothing.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Enter, Modifiers::NONE);
    assert_eq!(edits(&harness), before);
    assert_eq!(doc(&harness).splats().positions, original);

    // Redo brings the bend back, and Enter, the command panel's Deform,
    // applies it, going back to the tool before.
    key(&mut harness, Key::Y, Modifiers::COMMAND);
    assert!(harness.query_by_label("Deform Enter").is_some());
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.step();
    shot(&mut harness, "lattice_applied");
    assert_eq!(edits(&harness), before + 1);
    assert_eq!(harness.state_mut().active_tool_name(), start);
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Lattice Deform")
    );
    let bent = positions(&harness);
    // How far grid row `j` (at y = -1 + 2j/99) moved; only y may change.
    let shift = |j: usize| {
        let i = j * 100 + 50;
        let (a, b) = (bent[i], original[i]);
        assert!(
            (a[0] - b[0]).abs() < 1e-4 && (a[2] - b[2]).abs() < 1e-4,
            "{a:?}"
        );
        (a[1] - b[1]).abs()
    };
    let (near, far) = if row == 0 { (0, 99) } else { (99, 0) };
    let (near, middle, far) = (shift(near), shift(50), shift(far));
    assert!(near > 0.1, "dragged side moved {near}");
    // Barely: the lattice is padded, so the far side is just inside it.
    assert!(far < near * 0.01, "far side moved {far}");
    // Smooth bending: the middle moves too, but much less.
    assert!(
        middle > 0.01 && middle < near * 0.5,
        "{near} {middle} {far}"
    );

    // Undo (now of the document edit) restores the splats exactly.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(doc(&harness).splats().positions, original);

    // Escape, the command panel's Cancel, drops a bend and goes back to the
    // tool before.
    key(&mut harness, Key::T, Modifiers::NONE);
    harness.step();
    bend_top_row(&mut harness);
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.step();
    assert_eq!(harness.state_mut().active_tool_name(), start);
    key(&mut harness, Key::Enter, Modifiers::NONE);
    assert_eq!(doc(&harness).splats().positions, original);
    assert_eq!(edits(&harness), before);

    // Switching tools applies a pending bend rather than losing it.
    key(&mut harness, Key::T, Modifiers::NONE);
    harness.step();
    bend_top_row(&mut harness);
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Lattice Deform")
    );
    let reapplied = positions(&harness);
    for (a, b) in reapplied.iter().zip(&bent) {
        assert!((glam::Vec3::from(*a) - glam::Vec3::from(*b)).length() < 1e-5);
    }
}

/// The test grid stretched to 2 × 4 (long along Y), then turned 70° about
/// Y, so its normal points mostly sideways on screen.
fn tilted_patch() -> (SplatCloud, glam::Quat) {
    let tilt = glam::Quat::from_rotation_y(70f32.to_radians());
    let mut cloud = grid_cloud();
    for p in &mut cloud.positions {
        let v = tilt * glam::Vec3::new(p[0], p[1] * 2.0, p[2]);
        *p = v.into();
    }
    (cloud, tilt)
}

#[test]
fn local_axes_follow_the_selection() {
    let (cloud, tilt) = tilted_patch();
    let mut harness = or_skip!(harness_with(cloud));
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    // X along the long side, Y the patch's normal (both up to sign).
    let frame = axes(&mut harness);
    let normal = tilt * glam::Vec3::Z;
    assert!(
        (frame * glam::Vec3::X).dot(glam::Vec3::Y).abs() > 0.999,
        "{frame}"
    );
    assert!((frame * glam::Vec3::Y).dot(normal).abs() > 0.999, "{frame}");

    // Turning the selection turns its axes exactly with it.
    let pivot = pivot(&mut harness);
    let turn = glam::Quat::from_axis_angle(glam::Vec3::new(0.3, 1.0, -0.2).normalize(), 0.8);
    let delta = glam::Mat4::from_translation(pivot)
        * glam::Mat4::from_quat(turn)
        * glam::Mat4::from_translation(-pivot);
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::CommitTransform {
            delta,
            name: "Turn".into(),
        });
    harness.step();
    harness.step();
    assert!(axes(&mut harness).abs_diff_eq(turn * frame, 1e-4));
    // Undoing goes back to the shape's own axes.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(axes(&mut harness).abs_diff_eq(frame, 1e-4));

    // In Local mode, the move gizmo's Y arrow pushes the patch along its normal.
    harness
        .state_mut()
        .session
        .shared
        .transform_settings
        .orientation = gw_plugin_api::Orientation::Local;
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = screen_pos(&harness, pivot);
    let y_tip = screen_pos(&harness, pivot + frame * glam::Vec3::Y * 0.1);
    let along = (y_tip - center).normalized();
    let before = positions(&harness);
    drag(&mut harness, center + along * 70.0, center + along * 130.0);
    shot(&mut harness, "local_move_along_normal");
    let after = positions(&harness);
    let moved = glam::Vec3::from(after[0]) - glam::Vec3::from(before[0]);
    assert!(moved.length() > 0.05, "moved {moved}");
    let y = frame * glam::Vec3::Y;
    assert!(
        moved.normalize().dot(y).abs() > 0.999,
        "moved {moved} vs normal {y}"
    );
}

#[test]
fn local_axes_can_be_turned_by_hand() {
    let (cloud, _) = tilted_patch();
    let mut harness = or_skip!(harness_with(cloud));
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    let auto = axes(&mut harness);
    let set = |h: &mut Harness<'_, GausswerkApp>, a: Option<glam::Quat>| {
        h.state_mut()
            .frame_actions
            .push(ToolAction::SetLocalAxes(a));
        h.step();
        h.step();
    };

    // Set axes stick, are carried through a transform, and come back on undo.
    let mine = glam::Quat::from_rotation_z(0.4) * auto;
    set(&mut harness, Some(mine));
    assert!(axes(&mut harness).abs_diff_eq(mine, 1e-6));
    let pivot = pivot(&mut harness);
    let turn = glam::Quat::from_rotation_y(0.5);
    let delta = glam::Mat4::from_translation(pivot)
        * glam::Mat4::from_quat(turn)
        * glam::Mat4::from_translation(-pivot);
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::CommitTransform {
            delta,
            name: "Turn".into(),
        });
    harness.step();
    harness.step();
    assert!(axes(&mut harness).abs_diff_eq(turn * mine, 1e-4));
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(axes(&mut harness).abs_diff_eq(mine, 1e-6));
    // Auto goes back to the axes from the shape.
    set(&mut harness, None);
    assert!(axes(&mut harness).abs_diff_eq(auto, 1e-6));

    // Holding D and dragging a ring of the axes gizmo turns the axes only.
    harness.event(Event::Key {
        key: Key::D,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    assert!(harness.state().axes.editing);
    let center = screen_pos(&harness, pivot);
    let before = positions(&harness);
    // Along the view-axis ring: a circle of 100 points whatever the view, so
    // unlike the axis rings it doesn't move with the viewport's shape.
    drag(
        &mut harness,
        center + egui::vec2(0.0, -100.0),
        center + egui::vec2(70.7, -70.7),
    );
    shot(&mut harness, "edit_axes");
    harness.event(Event::Key {
        key: Key::D,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    assert!(!harness.state().axes.editing);
    assert!(
        !axes(&mut harness).abs_diff_eq(auto, 1e-3),
        "the axes should have turned"
    );
    assert_eq!(
        positions(&harness),
        before,
        "editing axes must not move splats"
    );

    // Esc leaves the Edit toggle.
    harness
        .state_mut()
        .session
        .shared
        .transform_settings
        .edit_axes = true;
    harness.step();
    key(&mut harness, Key::Escape, Modifiers::NONE);
    assert!(!harness.state().session.shared.transform_settings.edit_axes);
}

#[test]
fn scale_fields_mirror_past_zero_without_flattening() {
    let mut harness = or_skip!(harness());
    // The Placement section's Scale X field: right of the "Scale" label,
    // under the "X" column heading.
    let row = harness.get_by_label("Scale").rect().center().y;
    let column = harness
        .get_all_by_label("X")
        .map(|n| n.rect().center())
        .find(|p| (p.y - row).abs() < 120.0 && p.y < row)
        .expect("the X column heading")
        .x;
    let field = pos2(column, row);
    let steps = |h: &Harness<'_, GausswerkApp>| h.state().session.history().done_names().count();
    let before = steps(&harness);

    // Dragging far left takes the scale through zero: it mirrors, and no
    // frame of the drag flattens the layer.
    drag(&mut harness, field, field + egui::vec2(-600.0, 0.0));
    let s = cloud_scale(&harness);
    assert!(
        s.is_finite() && s.max_element() < 0.0,
        "dragged past zero: {s}"
    );
    assert!(s.abs().min_element() >= 1e-4, "{s}");
    assert!(doc(&harness).layers()[0].transform.is_valid());
    assert_eq!(steps(&harness), before + 1, "one undo step for the drag");
    // Nothing keeps committing afterwards, and dragging on stays put.
    for _ in 0..10 {
        harness.step();
    }
    assert_eq!(steps(&harness), before + 1);
    drag(&mut harness, field, field + egui::vec2(-300.0, 0.0));
    assert!(cloud_scale(&harness).is_finite());
    assert!(steps(&harness) <= before + 2);

    // And it can be scaled back up, and undone.
    drag(&mut harness, field, field + egui::vec2(1200.0, 0.0));
    assert!(cloud_scale(&harness).x > 0.5, "{}", cloud_scale(&harness));
    while steps(&harness) > before {
        harness.state_mut().undo_document();
    }
    harness.step();
    assert_eq!(cloud_scale(&harness), glam::Vec3::ONE);
}

/// With Uniform scale on, a drag of one scale takes all three along, by its
/// ratio, and is one undo step as it's let go.
#[test]
fn a_scale_field_takes_the_others_along() {
    let mut harness = or_skip!(harness());
    let scale = glam::Vec3::new(1.0, 2.0, -0.5);
    let change = LayerChange::Transform(gw_core::Trs {
        scale,
        ..gw_core::Trs::IDENTITY
    });
    make_edit(
        &mut harness,
        "Scale",
        Edit::ChangeLayer { layer: 0, change },
    );
    let settings = &mut harness.state_mut().session.shared.transform_settings;
    settings.uniform_scale = true;
    open_panel(&mut harness, "Placement");
    harness.run_steps(2);
    let steps = |h: &Harness<'_, GausswerkApp>| h.state().session.history().done_names().count();
    let before = steps(&harness);
    let field = harness.get_by_label("Scale X").rect().center();
    drag(&mut harness, field, field + egui::vec2(100.0, 0.0));
    harness.run_steps(2);
    let after = cloud_scale(&harness);
    assert!(after.x > 1.2, "{after}");
    assert!((after / scale).abs_diff_eq(glam::Vec3::splat(after.x), 1e-4));
    assert_eq!(steps(&harness), before + 1);
}

/// A selection's Placement fields apply when an edit ends, one undo step
/// that the gizmo follows, and its Mirror row mirrors it through its center.
#[test]
fn placement_fields_and_mirror_edit_the_selection() {
    let mut harness = or_skip!(harness());
    rail_pick(&mut harness, "Box Select (Q)");
    harness.step();
    let view = harness.state().viewport.rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    assert!(selected(&harness) > 4000);
    open_panel(&mut harness, "Placement");
    harness.run_steps(2);
    let steps = |h: &Harness<'_, GausswerkApp>| h.state().session.history().done_names().count();
    let before = steps(&harness);
    let pivot_before = pivot(&mut harness);

    // Position X, dragged right: the selection moves along +X when the drag ends.
    let row = harness.get_by_label("Position").rect().center().y;
    let column = harness
        .get_all_by_label("X")
        .map(|n| n.rect().center())
        .find(|p| (p.y - row).abs() < 120.0 && p.y < row)
        .expect("the X column heading")
        .x;
    let field = pos2(column, row);
    drag(&mut harness, field, field + egui::vec2(100.0, 0.0));
    harness.run_steps(2);
    assert_eq!(steps(&harness), before + 1, "one undo step for the drag");
    assert_eq!(
        harness.state().session.history().done_names().last(),
        Some("Transform Selection")
    );
    let moved = pivot(&mut harness) - pivot_before;
    assert!(
        moved.x > 0.1 && moved.y.abs() < 1e-4 && moved.z.abs() < 1e-4,
        "the gizmo's pivot follows: {moved}"
    );
    let d = doc(&harness);
    let i = (0..d.splats().len())
        .find(|&i| d.states()[i].is_selected())
        .unwrap();
    let x = d.splats().positions[i][0];
    let original = grid_cloud().positions[i];
    assert!(
        (x - original[0] - moved.x).abs() < 1e-4,
        "{x} vs {original:?}"
    );

    // Mirror X: the selection flips through its center, one more step.
    let center = pivot(&mut harness);
    harness.get_by_label("Mirror X").click();
    harness.run_steps(2);
    assert_eq!(
        harness.state().session.history().done_names().last(),
        Some("Mirror Selection")
    );
    let mirrored = doc(&harness).splats().positions[i];
    assert!(
        (mirrored[0] - (2.0 * center.x - x)).abs() < 1e-4,
        "{mirrored:?}"
    );
    assert_eq!(mirrored[1..], original[1..]);
    assert!((pivot(&mut harness) - center).length() < 1e-4);

    while steps(&harness) > before {
        harness.state_mut().undo_document();
    }
    harness.step();
    let back = glam::Vec3::from(doc(&harness).splats().positions[i]);
    assert!(
        (back - glam::Vec3::from(original)).length() < 1e-5,
        "{back}"
    );
}

/// The layer's Mirror row flips its scale on that axis, through the
/// gizmo's pivot (the center Scale works around).
#[test]
fn mirror_row_mirrors_the_layer_in_place() {
    let mut harness = or_skip!(harness());
    open_panel(&mut harness, "Placement");
    harness.run_steps(2);
    let world_box = |h: &Harness<'_, GausswerkApp>| {
        let d = doc(h);
        let m = d.layer_matrix(0);
        let placed = d
            .splats()
            .positions
            .iter()
            .map(|&p| m.transform_point3(p.into()));
        gw_core::bounds::points_box(placed)
    };
    let before = world_box(&harness);
    let p = pivot(&mut harness);
    harness.get_by_label("Mirror Y").click();
    harness.run_steps(2);
    assert_eq!(
        doc(&harness).layers()[0].transform.scale,
        glam::Vec3::new(1.0, -1.0, 1.0)
    );
    let after = world_box(&harness);
    let flip = |v: glam::Vec3| glam::Vec3::new(v.x, 2.0 * p.y - v.y, v.z);
    assert!(
        after
            .0
            .abs_diff_eq(flip(before.1).min(flip(before.0)), 1e-4)
            && after
                .1
                .abs_diff_eq(flip(before.0).max(flip(before.1)), 1e-4),
        "{before:?} → {after:?} through {p}"
    );
    assert_eq!(
        harness.state().session.history().done_names().last(),
        Some("Mirror Layer")
    );
}

#[test]
fn soft_move_carries_the_splats_near_the_selection() {
    let mut harness = or_skip!(harness());
    // Select the grid's left quarter (x < -0.5), soft selection on.
    let grid = grid_cloud();
    let x = |i: usize| grid.positions[i][0];
    let left = (0..doc(&harness).splats().len() as u32).filter(|&i| x(i as usize % 100) < -0.5);
    let select = Edit::Select {
        splats: Splats::Indices(left.collect()),
        mode: SelectionMode::Set,
    };
    make_edit(&mut harness, "t", select);
    harness.state_mut().session.shared.transform_settings.soft = true;
    harness
        .state_mut()
        .session
        .shared
        .transform_settings
        .soft_radius = 0.5;
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    let center = pivot(&mut harness);
    let center = screen_pos(&harness, center);
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-100.0, 0.0),
    );
    shot(&mut harness, "soft_move");
    let d = doc(&harness);
    let moved = |i: usize| d.splats().positions[i][0] - x(i);
    let (selected, near, farther, far) = (moved(10), moved(35), moved(45), moved(80));
    assert!(selected > 0.05, "moved along +X: {selected}");
    assert!(
        near < selected && farther < near && farther > 0.0,
        "{selected} {near} {farther}"
    );
    assert_eq!(far, 0.0);
    assert_eq!(harness.state().session.shared.counts.selected, 25 * 100);

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let back = &doc(&harness).splats().positions;
    for (a, b) in back.iter().zip(&grid.positions) {
        assert!(
            glam::Vec3::from(*a).abs_diff_eq((*b).into(), 1e-5),
            "{a:?} vs {b:?}"
        );
    }
}

/// A Placement row's ↺ sets that row back, exactly, and goes; the
/// section's dot, the whole transform. Each is one undo step.
#[test]
fn placement_resets_a_row_or_the_whole_transform() {
    let mut harness = or_skip!(harness());
    // Turned about every axis: a reset through a matrix product would
    // land a few ulps off its default.
    let moved = gw_core::Trs {
        translation: glam::Vec3::new(0.3, 0.1, 2.0),
        rotation: glam::Quat::from_euler(glam::EulerRot::XYZ, 0.2, 0.5, 0.1),
        scale: glam::Vec3::splat(1.3),
    };
    let change = LayerChange::Transform(moved);
    make_edit(&mut harness, "Move", Edit::ChangeLayer { layer: 0, change });
    open_panel(&mut harness, "Placement");
    harness.run_steps(2);
    harness.get_by_label("Reset Position").click();
    harness.run_steps(2);
    let t = doc(&harness).layers()[0].transform;
    assert_eq!(t.translation, glam::Vec3::ZERO);
    assert_eq!(
        (t.rotation, t.scale),
        (moved.rotation, moved.scale),
        "the rest kept"
    );
    assert!(harness.query_by_label("Reset Position").is_none());
    // Uniform scale doesn't spread a reset's ratio: all three are 1.
    harness
        .state_mut()
        .session
        .shared
        .transform_settings
        .uniform_scale = true;
    harness.get_by_label("Reset Scale").click();
    harness.run_steps(2);
    assert_eq!(doc(&harness).layers()[0].transform.scale, glam::Vec3::ONE);
    assert!(harness.query_by_label("Reset Scale").is_none());
    harness.get_by_label("Reset Placement section").click();
    harness.run_steps(2);
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
    assert_eq!(
        harness.state().session.history().done_names().last(),
        Some("Reset Placement")
    );
    assert!(harness.query_by_label("Reset Placement section").is_none());
    assert!(harness.query_by_label("Reset Rotation").is_none());
}
