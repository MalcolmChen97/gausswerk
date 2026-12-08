//! Output: Render Image saves the view as the viewport shows it.

use super::*;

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
