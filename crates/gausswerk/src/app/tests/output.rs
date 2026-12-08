//! Output: Render Image saves the view as the viewport shows it.

use super::*;
use gw_plugin_api::ActiveObject;

/// A file of its own in the temp folder, gone if it was there.
fn temp_file(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("gw_output_{}_{name}", std::process::id()));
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
        .find(|p| p.title() == "Render Image")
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
    let Some(mut harness) = sphere_and_quad() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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
    shot(&mut harness, "render_image_dialog");
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter")
        .click();
    harness.run_steps(3);
    finish_job(&mut harness);
    harness.step();
    // Named after the active layer (the quad, just imported).
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked, Some(("quad.png".to_owned(), "png".to_owned())));
    let status = harness.state().status.clone();
    assert!(status.starts_with("Saved gw_output_"), "{status}");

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
    let Some(mut harness) = sphere_and_quad() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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

/// View → Save View keeps the camera as an object: listed, active, with
/// its section. Its row's button goes back to it, and Set from viewport
/// moves it, as an undo step.
#[test]
fn saved_views_keep_the_camera_to_go_back_to() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    run_from_palette(&mut harness, "Save View");
    harness.run_steps(2);
    let saved = harness.state().camera.pose();
    let views = doc(&harness).views().to_vec();
    assert_eq!(views.len(), 1);
    assert_eq!((views[0].name.as_str(), views[0].pose), ("View 1", saved));
    assert_eq!(
        harness.state().shared.active_object,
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
    harness.get_by_label(gw_plugin_api::icons::SIGN_IN).click();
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
        harness.state().history.undo_name(),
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
    let object = harness.state().shared.active_object;
    let object = super::super::shared::Shared::active_object(object, doc(&harness));
    assert_eq!(object, ActiveObject::Layer(0));
}

/// View → New Camera Path starts a path at the camera, its timeline the
/// object bar. A key added from another camera goes after the first; Play
/// takes the camera from one to the other, and a click halfway along the
/// timeline puts it halfway between them.
#[test]
fn a_camera_path_plays_from_key_to_key() {
    use gw_plugin_api::icons;
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    run_from_palette(&mut harness, "New Camera Path");
    harness.run_steps(2);
    let first = harness.state().camera.pose();
    assert_eq!(doc(&harness).paths().len(), 1);
    assert_eq!(doc(&harness).paths()[0].keys[0].pose, first);
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::Path(0))
    );
    harness.get_by_label_contains("1 key · 0.0 s");

    // Elsewhere, Add Key: after the first key, as the playhead is on it.
    harness.state_mut().camera.orbit(0.8, 0.2);
    harness.step();
    let second = harness.state().camera.pose();
    harness.get_by_label(icons::PLUS).click();
    harness.run_steps(2);
    let keys = doc(&harness).paths()[0].keys.clone();
    assert_eq!(keys.len(), 2);
    assert_eq!((keys[1].time, keys[1].pose), (2.0, second));
    assert_eq!(harness.state().history.undo_name(), Some("Add Key"));
    harness.get_by_label_contains("2 keys · 2.0 s");
    shot(&mut harness, "camera_path");

    // Play goes back to the start, and on to the end.
    harness.get_by_label(icons::PLAY).click();
    harness.run_steps(2);
    assert!(harness.state().camera.eye().distance(second.eye) > 0.1);
    for _ in 0..600 {
        if harness.query_by_label(icons::PAUSE).is_none() {
            break;
        }
        harness.step();
    }
    assert!(
        harness.query_by_label(icons::PAUSE).is_none(),
        "still playing"
    );
    let end = harness.state().camera.pose();
    assert!(end.eye.abs_diff_eq(second.eye, 1e-3), "{end:?} {second:?}");

    // Halfway along the timeline, halfway between the keys: the camera
    // eases out of one and into the other alike.
    let track = harness.get_by_label("Timeline").rect();
    let line = track.shrink2(egui::vec2(8.0, 0.0));
    click_at(&mut harness, line.center());
    harness.run_steps(2);
    let half = harness.state().camera.pose();
    let mid = (first.eye + second.eye) / 2.0;
    assert!(half.eye.abs_diff_eq(mid, 1e-3), "{half:?} {mid}");
}

#[test]
fn render_image_does_nothing_when_the_dialog_is_cancelled() {
    let Some(mut harness) = sphere_and_quad() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    harness.state_mut().pickers.save = Box::new(|_, _| None);
    open_panel(&mut harness, "Render Image");
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter")
        .click();
    harness.run_steps(3);
    assert!(harness.state().jobs.running().is_none());
    harness.get_by_role_and_label(egui::accesskit::Role::Button, "Render Enter");
}
