//! Output: saved views, camera paths (keys, timeline, handles), Render
//! Image (the view as the viewport shows it) and Render Video (a camera
//! path's flight).

use gw_plugin_api::ActiveObject;

use super::*;

/// A file of its own in the temp folder, gone if it was there.
fn temp_file(name: &str) -> std::path::PathBuf {
    let path = temp_path(name);
    let _ = std::fs::remove_file(&path);
    path
}

/// Sets Render Image's settings, as its panel loads them.
fn render_settings(harness: &mut Harness<'_, GausswerkApp>, json: &str) {
    harness
        .state_mut()
        .registry
        .panels_mut()
        .iter_mut()
        .find(|p| p.about().name == "Render Image")
        .expect("the Render Image panel")
        .load_settings(json);
}

/// The splat sphere, and beside it a red quad: a mesh, which the picture
/// shows too.
fn sphere_and_quad() -> Option<Harness<'static, GausswerkApp>> {
    let mut harness = harness_with(splat_sphere(0.8, 20_000))?;
    let mut layer = harness
        .state()
        .mesh_layer("quad.glb", red_quad(1.0, 1.4, -0.2, 0.2, 0.0));
    layer.transform = gw_core::Trs::IDENTITY;
    harness
        .state_mut()
        .import_mesh_layer("quad.glb".into(), layer);
    harness.step();
    Some(harness)
}

#[test]
fn render_image_saves_what_the_viewport_shows() {
    let mut harness = or_skip!(sphere_and_quad());
    let path = temp_file("render.png");
    let asked = Arc::new(std::sync::Mutex::new(None));
    let (to, seen) = (path.clone(), Arc::clone(&asked));
    harness.state_mut().pickers.save = Box::new(move |name, (_, extension)| {
        *seen.lock().unwrap() = Some((name.to_owned(), extension.to_owned()));
        Some(to.clone())
    });
    // The viewport's size, so the picture's pixels are the viewport's.
    render_settings(&mut harness, r#"{"size":"Viewport","transparent":true}"#);
    open_panel(&mut harness, "Render Image");
    shot(&mut harness, "render_image_panel");
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter")
        .click();
    harness.run_steps(3);
    finish_job(&mut harness);
    harness.step();
    // Named after the active layer (the quad, just imported).
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked, Some(("quad.png".to_owned(), "png".to_owned())));
    let status = harness.state().toasts.status.clone();
    assert!(status.starts_with("Saved gausswerk_test_"), "{status}");

    let picture = image::open(&path).expect("the picture").to_rgba8();
    let _ = std::fs::remove_file(&path);
    let rect = harness.state().viewport.rect;
    let ppp = harness.ctx.pixels_per_point();
    let size = (rect.size() * ppp).round();
    assert_eq!(picture.dimensions(), (size.x as u32, size.y as u32));
    let at = |world: glam::Vec3| {
        let p = (screen_pos(&harness, world) - rect.min) * ppp;
        picture.get_pixel(p.x as u32, p.y as u32).0
    };
    // The splats and the mesh, where the viewport shows them, and nothing
    // where it shows only the background, which was left out.
    let sphere = at(glam::Vec3::ZERO);
    let quad = at(glam::Vec3::new(1.2, 0.0, 0.0));
    assert!(is_red(sphere) && sphere[3] == 255, "{sphere:?}");
    assert!(is_red(quad) && quad[3] == 255, "{quad:?}");
    assert_eq!(picture.get_pixel(1, 1).0[3], 0);
    // The panel is set up again, to render another.
    harness.get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter");
}

#[test]
fn render_image_of_another_shape_shows_what_its_frame_holds() {
    let mut harness = or_skip!(sphere_and_quad());
    let path = temp_file("square.png");
    let to = path.clone();
    harness.state_mut().pickers.save = Box::new(move |_, _| Some(to.clone()));
    render_settings(&mut harness, r#"{"size":"Custom","custom":[300,300]}"#);
    open_panel(&mut harness, "Render Image");
    harness.get_by_label_contains("300 × 300 PNG");
    shot(&mut harness, "render_image_square_frame");
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter")
        .click();
    harness.run_steps(3);
    finish_job(&mut harness);
    let picture = image::open(&path).expect("the picture").to_rgba8();
    let _ = std::fs::remove_file(&path);
    assert_eq!(picture.dimensions(), (300, 300));
    // The sphere in the middle; the background behind it, opaque.
    assert!(is_red(picture.get_pixel(150, 150).0));
    let corner = picture.get_pixel(2, 2).0;
    assert!(!is_red(corner) && corner[3] == 255, "{corner:?}");
}

/// A saved view's camera becomes a camera path's key from the Keys
/// section's menu.
#[test]
fn a_saved_view_becomes_a_key() {
    let mut harness = or_skip!(harness());
    harness.state_mut().camera.orbit(0.6, 0.1);
    harness.step();
    run_from_palette(&mut harness, "Save View");
    harness.run_steps(2);
    let view = doc(&harness).views()[0].pose;
    harness.state_mut().camera.orbit(-1.2, 0.0);
    harness.step();
    run_from_palette(&mut harness, "New Camera Path");
    harness.run_steps(2);
    // The playhead alone to 3 s: the camera wasn't put on the path.
    let at = on_timeline(&harness, 3.0, 10.0, false);
    click_at(&mut harness, at);
    harness.get_by_label_contains("Add key from view").click();
    harness.run_steps(2);
    harness.get_all_by_label("View 1").last().unwrap().click();
    harness.run_steps(2);
    let path = doc(&harness).paths()[0].clone();
    assert_eq!(path.keys.len(), 2);
    assert!(
        (path.keys[1].time - 3.0).abs() < 0.05,
        "{}",
        path.keys[1].time
    );
    assert_eq!(path.keys[1].pose, view);
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Add Key")
    );
    // The camera went to it (but for rounding: the camera keeps angles, not
    // the eye), and the menu updates that key.
    let camera = harness.state().camera.pose();
    assert!(camera.eye.distance(view.eye) < 1e-4, "{camera:?}");
    harness.get_by_label_contains("Update key from view");
}

/// View → Save View keeps the camera as an object: listed, active, with
/// its section. Its row's button goes back to it, and Set from viewport
/// moves it, as an undo step.
#[test]
fn saved_views_keep_the_camera_to_go_back_to() {
    let mut harness = or_skip!(harness());
    run_from_palette(&mut harness, "Save View");
    harness.run_steps(2);
    let saved = harness.state().camera.pose();
    let views = doc(&harness).views().to_vec();
    assert_eq!(views.len(), 1);
    assert_eq!((views[0].name.as_str(), views[0].pose), ("View 1", saved));
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::View(0))
    );
    // Its row and its header, and its section with the camera.
    assert_eq!(harness.query_all_by_label_contains("View 1").count(), 2);
    harness.get_by_label_contains("Perspective · 50°");
    harness.get_by_label("Looks at");
    shot(&mut harness, "saved_view");

    // Orbited away, the row's button goes back.
    harness.state_mut().camera.orbit(0.8, 0.3);
    harness.state_mut().camera.distance *= 3.0;
    harness.step();
    assert!(harness.state().camera.eye().distance(saved.eye) > 0.1);
    shot(&mut harness, "saved_view_seen");
    harness.get_by_label("Go to the view.").click();
    harness.run_steps(2);
    let back = harness.state().camera.pose();
    assert!(back.eye.abs_diff_eq(saved.eye, 1e-3), "{back:?} {saved:?}");
    assert!(back.target.abs_diff_eq(saved.target, 1e-5));

    // Set from viewport makes it the camera as it is, as an undo step.
    harness.state_mut().camera.orbit(-0.5, 0.0);
    harness.step();
    harness.get_by_label("Set from viewport").click();
    harness.run_steps(2);
    let here = harness.state().camera.pose();
    assert_eq!(doc(&harness).views()[0].pose, here);
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Set View from Viewport")
    );
    harness.state_mut().undo_document();
    harness.step();
    assert_eq!(doc(&harness).views()[0].pose, saved);

    // Deleted from its header's menu, the layer is active again.
    harness
        .get_by_label(gw_plugin_api::icons::DOTS_THREE)
        .click();
    harness.run_steps(2);
    harness.get_by_label("Delete").click();
    harness.run_steps(2);
    assert!(doc(&harness).views().is_empty());
    assert_eq!(
        harness.state().session.active_object(),
        Some(ActiveObject::Layer(0))
    );
}

/// Where `time` is on the camera path's timeline (its duration `end`): in
/// the ruler, or in the keys' lane under it.
fn on_timeline(harness: &Harness<'_, GausswerkApp>, time: f32, end: f32, lane: bool) -> Pos2 {
    let rect = harness.get_by_label("Timeline").rect();
    let (left, right) = (rect.left() + 8.0, rect.right() - 8.0);
    // The lane's middle, over the strip under it.
    let y = if lane {
        rect.bottom() - 16.0
    } else {
        rect.top() + 8.0
    };
    egui::pos2(left + (right - left) * time / end, y)
}

/// The active saved view's camera has the handles a path's key has: the
/// dot at its eye moves it, the ring where it looks aims it at the surface.
#[test]
fn a_saved_views_camera_is_moved_by_its_handles() {
    let mut harness = or_skip!(harness());
    harness.state_mut().camera.orbit(0.5, 0.2);
    harness.step();
    run_from_palette(&mut harness, "Save View");
    harness.run_steps(2);
    let saved = doc(&harness).views()[0].pose;
    // Seen from elsewhere: from its own eye, it has no handles.
    harness.state_mut().camera.distance *= 3.0;
    harness.state_mut().camera.orbit(-0.9, 0.0);
    harness.run_steps(2);

    let at = screen_pos(&harness, saved.eye);
    press_and_move(&mut harness, at, at + egui::vec2(0.0, -40.0));
    release(&mut harness, at + egui::vec2(0.0, -40.0));
    let moved = doc(&harness).views()[0].pose;
    assert!(moved.eye.distance(saved.eye) > 1e-3, "{moved:?}");
    assert_eq!(moved.target, saved.target);
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Move View")
    );

    let at = screen_pos(&harness, moved.target);
    press_and_move(&mut harness, at, at + egui::vec2(25.0, 20.0));
    harness.run_steps(4);
    release(&mut harness, at + egui::vec2(25.0, 20.0));
    let aimed = doc(&harness).views()[0].pose;
    assert_eq!(aimed.eye, moved.eye);
    assert!(aimed.target.distance(moved.target) > 1e-3, "{aimed:?}");
    assert!(aimed.target.z.abs() < 0.01, "on the grid: {aimed:?}");
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Aim View")
    );
    assert_eq!(doc(&harness).selected_count(), 0, "the tool had none of it");
    shot(&mut harness, "saved_view_handles");
}

/// A click on a camera path's line or a saved view's camera, with the
/// select tool, makes it the active object rather than selecting splats.
#[test]
fn paths_and_views_are_picked_in_the_viewport() {
    let mut harness = or_skip!(harness());
    harness.state_mut().camera.orbit(0.5, 0.2);
    harness.step();
    run_from_palette(&mut harness, "Save View");
    harness.run_steps(2);
    harness.state_mut().camera.orbit(-0.5, -0.2);
    harness.step();
    run_from_palette(&mut harness, "New Camera Path");
    harness.run_steps(2);
    harness.state_mut().camera.orbit(-0.6, 0.0);
    harness.step();
    let at = on_timeline(&harness, 4.0, 10.0, false);
    click_at(&mut harness, at);
    harness
        .get_by_label(&format!("{} Add key", gw_plugin_api::icons::PLUS))
        .click();
    harness.run_steps(2);
    let path = doc(&harness).paths()[0].clone();
    let view = doc(&harness).views()[0].pose;
    // From further away, with the layer active: both in sight.
    harness
        .state_mut()
        .set_active_object(ActiveObject::Layer(0));
    harness.state_mut().camera.distance *= 3.0;
    harness.run_steps(2);

    // Halfway between its two keys' eyes, the path's line (eased at both
    // ends alike, it goes straight between them).
    let mid = (path.keys[0].pose.eye + path.keys[1].pose.eye) / 2.0;
    let at = screen_pos(&harness, mid);
    click_at(&mut harness, at);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Path(0))
    );
    assert_eq!(doc(&harness).selected_count(), 0, "nothing selected");
    shot(&mut harness, "picked_path");
    let at = screen_pos(&harness, view.eye);
    click_at(&mut harness, at);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::View(0))
    );
    // The path is drawn by its overlay again from the frame after its
    // handles last ran.
    harness.run_steps(3);
    shot(&mut harness, "picked_view");
}

/// A key's camera has handles in the viewport: a click on its eye puts the
/// playhead on it, a drag moves it (looking at what it did), and the ring
/// where the key at the playhead looks aims it.
#[test]
fn a_keys_camera_is_moved_by_its_handles() {
    let mut harness = or_skip!(harness());
    run_from_palette(&mut harness, "New Camera Path");
    harness.run_steps(2);
    harness.state_mut().camera.orbit(-0.6, 0.0);
    harness.step();
    let at = on_timeline(&harness, 4.0, 10.0, false);
    click_at(&mut harness, at);
    harness
        .get_by_label(&format!("{} Add key", gw_plugin_api::icons::PLUS))
        .click();
    harness.run_steps(2);
    // From further away and aside, so no handle is over another.
    harness.state_mut().camera.distance *= 3.0;
    harness.state_mut().camera.orbit(0.3, 0.3);
    harness.run_steps(2);
    let path = |harness: &Harness<'_, GausswerkApp>| doc(harness).paths()[0].clone();
    let first = path(&harness).keys[0].pose;

    // A click on the first key's eye: the playhead goes there.
    let at = screen_pos(&harness, first.eye);
    click_at(&mut harness, at);
    harness.get_by_label_contains("0.0 /");
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Path(0))
    );

    // Dragged, the eye moves; the camera looks at what it did.
    press_and_move(&mut harness, at, at + egui::vec2(40.0, 0.0));
    release(&mut harness, at + egui::vec2(40.0, 0.0));
    let moved = path(&harness).keys[0].pose;
    assert!(moved.eye.distance(first.eye) > 1e-3, "{moved:?}");
    assert_eq!(moved.target, first.target);
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Move Key Camera")
    );
    shot(&mut harness, "camera_path_handles");

    // Its ring, where it looks: dragged, it aims the camera at the surface
    // under the pointer (the grid, at z = 0).
    let at = screen_pos(&harness, moved.target);
    press_and_move(&mut harness, at, at + egui::vec2(0.0, 30.0));
    harness.run_steps(4);
    release(&mut harness, at + egui::vec2(0.0, 30.0));
    let aimed = path(&harness).keys[0].pose;
    assert_eq!(aimed.eye, moved.eye);
    assert!(aimed.target.distance(moved.target) > 1e-3, "{aimed:?}");
    assert!(aimed.target.z.abs() < 0.01, "on the grid: {aimed:?}");
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Aim Key Camera")
    );
    assert_eq!(doc(&harness).selected_count(), 0, "the tool had none of it");
}

/// The wheel over the timeline zooms it around the pointer, not the
/// viewport's camera; double-clicking the strip that then shows the part
/// shown shows all of it again.
#[test]
fn a_camera_paths_timeline_zooms() {
    let mut harness = or_skip!(harness());
    run_from_palette(&mut harness, "New Camera Path");
    harness.run_steps(2);
    let camera = harness.state().camera.pose();
    let at = on_timeline(&harness, 4.0, 10.0, false);
    wheel(&mut harness, at);
    assert_eq!(harness.state().camera.pose(), camera, "the camera stays");
    // 4 s is where it was; the right end is before the path's.
    click_at(&mut harness, at);
    harness.get_by_label_contains("4.0 /");
    let end = on_timeline(&harness, 10.0, 10.0, false);
    click_at(&mut harness, end);
    assert!(harness.query_by_label_contains("10.0 /").is_none());
    shot(&mut harness, "camera_path_zoomed");

    // The strip under the lane: double-clicked, all of it again. The click
    // on the ruler is let pass first (double clicks may be slow here), or
    // the second click on the strip would count as a third one with it.
    harness
        .ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 3.0);
    harness.run_steps(30);
    let rect = harness.get_by_label("Timeline").rect();
    double_click(
        &mut harness,
        egui::pos2(rect.center().x, rect.bottom() - 3.0),
    );
    harness.run_steps(2);
    click_at(&mut harness, end);
    harness.get_by_label_contains("10.0 /");
}

/// View → New Camera Path starts a path at the camera, its timeline the
/// object bar. The playhead goes anywhere along the path's length, keys
/// or none under it; the key button adds the camera there, or updates the
/// key the playhead is on; a key is dragged in its lane; Play and a click
/// halfway between keys move the camera along.
#[test]
fn a_camera_path_is_keyed_on_its_timeline() {
    use gw_plugin_api::gw_core::camera_path::KeyMotion;
    use gw_plugin_api::icons;
    let mut harness = or_skip!(harness());
    run_from_palette(&mut harness, "New Camera Path");
    harness.run_steps(2);
    let first = harness.state().camera.pose();
    let path = |harness: &Harness<'_, GausswerkApp>| doc(harness).paths()[0].clone();
    assert_eq!(
        (path(&harness).keys.len(), path(&harness).duration),
        (1, 10.0)
    );
    assert_eq!(path(&harness).keys[0].pose, first);
    assert_eq!(
        harness.state().session.shared.active_object,
        Some(ActiveObject::Path(0))
    );
    harness.get_by_label_contains("1 key · 10.0 s");
    // On the first key: the button updates it.
    harness.get_by_label(&format!("{} Update key", icons::ARROWS_CLOCKWISE));

    // A click in the ruler puts the playhead past the last key; the camera,
    // which the timeline hasn't moved yet, stays.
    let at = on_timeline(&harness, 4.0, 10.0, false);
    click_at(&mut harness, at);
    harness.get_by_label_contains("4.0 /");
    assert_eq!(harness.state().camera.pose(), first);
    harness.state_mut().camera.orbit(0.8, 0.2);
    harness.step();
    let second = harness.state().camera.pose();
    harness
        .get_by_label(&format!("{} Add key", icons::PLUS))
        .click();
    harness.run_steps(2);
    let keys = path(&harness).keys;
    assert_eq!(keys.len(), 2);
    assert!((keys[1].time - 4.0).abs() < 0.05, "{}", keys[1].time);
    assert_eq!(keys[1].pose, second);
    assert_eq!(path(&harness).duration, 10.0, "the length stays");
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Add Key")
    );
    shot(&mut harness, "camera_path");

    // On that key now: Update key gives it the camera as it is.
    harness.state_mut().camera.orbit(-0.2, 0.0);
    harness.step();
    let third = harness.state().camera.pose();
    harness
        .get_by_label(&format!("{} Update key", icons::ARROWS_CLOCKWISE))
        .click();
    harness.run_steps(2);
    assert_eq!(
        (path(&harness).keys.len(), path(&harness).keys[1].pose),
        (2, third)
    );
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Update Key")
    );

    // A shot framed before the playhead is moved stays: once the camera
    // has moved, the playhead moves alone.
    harness.state_mut().camera.orbit(0.3, 0.0);
    harness.step();
    let framed = harness.state().camera.pose();
    let at = on_timeline(&harness, 2.0, 10.0, false);
    click_at(&mut harness, at);
    harness.get_by_label_contains("2.0 /");
    assert_eq!(harness.state().camera.pose(), framed);
    // Follow puts the camera back on the path, at the playhead.
    harness.get_by_label_contains("Follow").click();
    harness.run_steps(2);
    let on_path = harness.state().camera.pose();
    assert!(on_path.eye.distance(framed.eye) > 1e-4, "{on_path:?}");
    shot(&mut harness, "camera_path_follow");

    // Dragging in the ruler from the key moves the playhead, not the key.
    let (from, to) = (
        on_timeline(&harness, keys[1].time, 10.0, false),
        on_timeline(&harness, 7.0, 10.0, false),
    );
    press_and_move(&mut harness, from, to);
    release(&mut harness, to);
    assert!((path(&harness).keys[1].time - keys[1].time).abs() < 1e-6);
    harness.get_by_label_contains("7.0 /");

    // Dragging the key in its lane moves it.
    let (from, to) = (
        on_timeline(&harness, keys[1].time, 10.0, true),
        on_timeline(&harness, 6.0, 10.0, true),
    );
    press_and_move(&mut harness, from, to);
    release(&mut harness, to);
    let moved = path(&harness).keys[1].time;
    assert!((moved - 6.0).abs() < 0.05, "{moved}");
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Move Key")
    );

    // Right-clicking the key: how the camera moves through it.
    let at = on_timeline(&harness, moved, 10.0, true);
    click_with(&mut harness, PointerButton::Secondary, at, Modifiers::NONE);
    harness.run_steps(2);
    harness.get_by_label_contains("Stop").click();
    harness.run_steps(2);
    assert_eq!(path(&harness).keys[1].motion, KeyMotion::Stop);
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Change Key Motion")
    );

    // Play moves the camera on from the playhead.
    let at = on_timeline(&harness, 1.0, 10.0, false);
    click_at(&mut harness, at);
    harness.get_by_label(icons::PLAY).click();
    harness.run_steps(20);
    shot(&mut harness, "camera_path_playing");
    let playing = harness.state().camera.pose();
    assert!(playing.eye.distance(first.eye) > 1e-4 && playing.eye.distance(third.eye) > 1e-4);
    harness.get_by_label(icons::PAUSE).click();
    harness.run_steps(2);

    // Looping, playing goes on from the start at the end.
    harness.get_by_label(icons::REPEAT).click();
    let at = on_timeline(&harness, 9.9, 10.0, false);
    click_at(&mut harness, at);
    harness.get_by_label(icons::PLAY).click();
    harness.run_steps(20);
    // Still playing past the end: Pause shows, not Play.
    harness.get_by_label(icons::PAUSE).click();
    harness.run_steps(2);
    harness.get_by_label(icons::REPEAT).click();

    // Halfway between the keys, halfway between their cameras: the camera
    // eases out of one and into the other alike.
    let at = on_timeline(&harness, moved / 2.0, 10.0, false);
    click_at(&mut harness, at);
    let half = harness.state().camera.pose();
    let mid = (first.eye + third.eye) / 2.0;
    assert!(
        half.eye.distance(mid) < 0.02 * first.distance(),
        "{half:?} {mid}"
    );
}

#[test]
fn render_image_does_nothing_when_the_dialog_is_cancelled() {
    let mut harness = or_skip!(sphere_and_quad());
    harness.state_mut().pickers.save = Box::new(|_, _| None);
    open_panel(&mut harness, "Render Image");
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter")
        .click();
    harness.run_steps(3);
    assert!(harness.state().jobs.running().is_none());
    harness.get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter");
}

/// Render Video flies the path made at the camera and saves it as an MP4
/// file named after it, a frame per tick of its length.
#[test]
fn render_video_saves_a_camera_paths_flight() {
    let mut harness = or_skip!(sphere_and_quad());
    run_from_palette(&mut harness, "New Camera Path");
    harness.run_steps(2);
    // A second long, so the test encodes few frames.
    let mut path = doc(&harness).paths()[0].clone();
    path.duration = 1.0;
    let edit = gw_core::Edit::ChangePath { index: 0, path };
    let named = gw_core::Named::new("Duration", edit, doc(&harness));
    assert!(harness.state_mut().apply_edit(named));
    harness.step();

    let file = temp_file("flight.mp4");
    let asked = Arc::new(std::sync::Mutex::new(None));
    let (to, seen) = (file.clone(), Arc::clone(&asked));
    harness.state_mut().pickers.save = Box::new(move |name, (_, extension)| {
        *seen.lock().unwrap() = Some((name.to_owned(), extension.to_owned()));
        Some(to.clone())
    });
    harness
        .state_mut()
        .registry
        .panels_mut()
        .iter_mut()
        .find(|p| p.about().name == "Render Video")
        .expect("the Render Video panel")
        .load_settings(r#"{"size":"Custom","custom":[64,48],"fps":24}"#);
    open_panel(&mut harness, "Render Video");
    harness.get_by_label_contains("64 × 48, 1.0 s, 25 frames");
    shot(&mut harness, "render_video_panel");
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter")
        .click();
    harness.run_steps(3);
    finish_job(&mut harness);
    harness.step();
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked, Some(("Path 1.mp4".to_owned(), "mp4".to_owned())));
    let status = harness.state().toasts.status.clone();
    assert!(status.contains("(64 × 48, 1.0 s at 24 fps)"), "{status}");

    let video = std::fs::read(&file).expect("the video");
    let _ = std::fs::remove_file(&file);
    let find = |kind: &[u8]| video.windows(4).position(|w| w == kind).expect("the box");
    assert_eq!(&video[4..8], b"ftyp");
    // 25 samples of 64 × 48.
    let stsz = find(b"stsz");
    assert_eq!(&video[stsz + 12..stsz + 16], 25u32.to_be_bytes());
    // The sample entry, not the brand of that name in `ftyp`.
    let stsd = find(b"stsd");
    let av01 = stsd + video[stsd..].windows(4).position(|w| w == b"av01").unwrap();
    assert_eq!(&video[av01 + 28..av01 + 32], [0, 64, 0, 48]);
}

/// A view job whose work is on the UI thread ([`ViewSink::on_ui`]) gets
/// its views there, then is polled once a frame, ending the job when it
/// says, as the browser's video encoder does after its last frames.
#[test]
fn work_on_the_ui_thread_is_polled_until_it_ends() {
    use gw_plugin_api::gw_core::views::{ViewCamera, ViewImage};
    use gw_plugin_api::{
        JobError, JobHandle, JobOutput, ViewJob, ViewOutput, ViewRequest, ViewSink,
    };

    struct Waits {
        views: usize,
        /// Polls left once every view is in.
        polls: usize,
        thread: std::thread::ThreadId,
    }

    impl ViewSink for Waits {
        fn view(&mut self, _: usize, image: ViewImage) {
            assert_eq!(std::thread::current().id(), self.thread);
            assert!(image.into_shown().is_some());
            self.views += 1;
        }

        fn finish(self: Box<Self>, _: gw_core::progress::Span<'_>) -> Result<JobOutput, JobError> {
            panic!("work on the UI thread isn't finished in the background");
        }

        fn on_ui(&self) -> bool {
            true
        }

        fn poll_finish(&mut self) -> Option<Result<JobOutput, JobError>> {
            assert_eq!(std::thread::current().id(), self.thread);
            if self.views < 3 {
                return None;
            }
            self.polls = self.polls.checked_sub(1)?;
            (self.polls == 0).then(|| {
                Ok(JobOutput {
                    message: format!("{} views", self.views),
                    ..Default::default()
                })
            })
        }
    }

    let mut harness = or_skip!(sphere_and_quad());
    let camera = ViewCamera::look_to(
        glam::Vec3::new(0.0, 0.0, 4.0),
        glam::Vec3::NEG_Z,
        glam::Vec3::Y,
        0.8,
        32,
        24,
    );
    let request = ViewRequest::new(vec![camera; 3], ViewOutput::Shown { transparent: false });
    harness.state_mut().run_view_job(ViewJob {
        name: "Waits".into(),
        handle: JobHandle::default(),
        sink: Box::new(Waits {
            views: 0,
            polls: 5,
            thread: std::thread::current().id(),
        }),
        request,
    });
    finish_job(&mut harness);
    assert_eq!(harness.state().toasts.status, "3 views");
}

/// In the Keys section a key's time and the path's length are shown as they're
/// typed, and each is one undo step once it's entered; a key's motion is picked
/// from its menu.
#[test]
fn the_keys_section_changes_times_and_motions() {
    use gw_plugin_api::gw_core::camera_path::{CameraPath, KeyMotion, PathKey};
    use gw_plugin_api::icons;
    let mut harness = or_skip!(harness());
    let pose = harness.state().camera.pose();
    let keys = [0.0, 2.0, 5.0].map(|at| PathKey::new(at, pose));
    let path = CameraPath {
        name: "Path 1".into(),
        visible: true,
        duration: 8.0,
        keys: keys.to_vec(),
    };
    harness.state_mut().edit("Fill", Edit::AddPath { path });
    harness.state_mut().session.shared.active_object = Some(ActiveObject::Path(0));
    harness.run_steps(3);
    let path = |h: &Harness<'_, GausswerkApp>| doc(h).paths()[0].clone();
    let last = |h: &Harness<'_, GausswerkApp>| {
        let undo = h.state().session.history().undo_name();
        undo.map(str::to_owned)
    };

    set_drag_value(&mut harness, 2.0, 3.5);
    harness.run_steps(2);
    assert_eq!(path(&harness).keys[1].time, 3.5);
    assert_eq!(last(&harness).as_deref(), Some("Change Key Time"));

    // The section's field, not the bar's: beside its label.
    let label = egui::accesskit::Role::Label;
    let line = harness.get_by_role_and_label(label, "Duration").rect();
    let field = harness
        .get_all_by_role(egui::accesskit::Role::SpinButton)
        .map(|node| node.rect())
        .find(|rect| (rect.center().y - line.center().y).abs() < 6.0)
        .expect("the duration's field");
    let at = field.center();
    click_with(&mut harness, PointerButton::Primary, at, Modifiers::NONE);
    harness.event(Event::Text("12".into()));
    harness.run_steps(2);
    assert_eq!(path(&harness).duration, 8.0, "typed, but not entered");
    key(&mut harness, Key::Enter, Modifiers::NONE);
    harness.run_steps(3);
    assert_eq!(path(&harness).duration, 12.0);
    assert_eq!(last(&harness).as_deref(), Some("Change Path Duration"));

    let motions = harness.get_all_by_label(icons::CIRCLE);
    let lowest = motions.max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    lowest.expect("the last key's motion").click();
    harness.run_steps(2);
    shot(&mut harness, "keys_motion_menu");
    harness.get_by_label_contains("Stop").click();
    harness.run_steps(2);
    let motions = path(&harness)
        .keys
        .iter()
        .map(|key| key.motion)
        .collect::<Vec<_>>();
    assert_eq!(
        motions,
        [KeyMotion::Smooth, KeyMotion::Smooth, KeyMotion::Stop]
    );
}
