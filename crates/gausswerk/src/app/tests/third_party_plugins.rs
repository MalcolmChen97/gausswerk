//! Plugins in the app: the example plugin, given to the app as a program of its own
//! gives it one ([`crate::Gausswerk::plugin`]).

use super::*;

/// The app over the grid, with the example plugin.
fn example_harness() -> Option<Harness<'static, GausswerkApp>> {
    let app = crate::Gausswerk::default().plugin(gw_plugin_example::plugin());
    harness_of(app, grid_cloud())
}

/// The example Probe tool's pins stay drawn after switching away from it
/// ([`gw_plugin_api::Tool::viewport_overlay`]).
#[test]
fn an_inactive_tool_draws_its_overlay() {
    let mut harness = or_skip!(example_harness());
    let at = screen_pos(&harness, glam::Vec3::new(0.5, 0.5, 0.0));
    // The pin's color (`probe_tool::PIN`) just around `at`: while the tool
    // is active, the hover ring darkens its very center.
    let pinned = |h: &mut Harness<'_, GausswerkApp>| {
        let image = h.render().expect("render");
        let ppp = h.ctx.pixels_per_point();
        [[-3.0, 0.0], [3.0, 0.0], [0.0, -3.0], [0.0, 3.0]]
            .into_iter()
            .all(|[dx, dy]| {
                let p = (at + egui::vec2(dx, dy)) * ppp;
                let [r, g, b, _] = image.get_pixel(p.x as u32, p.y as u32).0;
                b > 200 && g > 170 && (60..180).contains(&r)
            })
    };
    assert!(!pinned(&mut harness), "no pin yet");
    let probe = harness
        .state_mut()
        .registry
        .tools_mut()
        .iter()
        .position(|t| t.about().name == "Probe")
        .expect("Probe tool");
    harness.state_mut().set_tool(Some(probe));
    harness.event(Event::PointerMoved(at));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    // The click's pick takes a few frames to come back.
    harness.run_steps(10);
    assert!(pinned(&mut harness), "pinned while active");
    harness.state_mut().set_tool(None);
    harness.step();
    assert!(pinned(&mut harness), "still drawn after leaving");
}

/// The example plugin's panels and menu item, end to end: commands and a
/// Properties section like built-in ones, their edits undoable.
#[test]
fn the_example_plugins_panels_and_menu_item_work() {
    let mut harness = or_skip!(example_harness());
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    let panels = panel_infos(&mut harness.state_mut().registry);
    assert!(column::is_command(
        &panels,
        "gausswerk.example-native/thin-out"
    ));
    assert!(column::is_command(
        &panels,
        "gausswerk.example-native/height-filter"
    ));
    assert!(column::is_section(
        &panels,
        "gausswerk.example-native/notes"
    ));
    open_panel(&mut harness, "Thin Out");
    // A background job, whose message is the result line once it ends.
    harness.get_by_label("Thin out selection Enter").click();
    finish_job(&mut harness);
    harness.step();
    let kept = selected(&harness);
    assert!((4_500..5_500).contains(&kept), "kept {kept}");
    harness.get_by_label_contains("Kept about 50 % of 10\u{a0}000 splats.");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 10_000);
    close_command(&mut harness, "gausswerk.example-native/thin-out");

    // Its Notes section of Properties keeps a note on the layer, as one
    // undo step.
    open_panel(&mut harness, "Notes");
    let field = egui::accesskit::Role::MultilineTextInput;
    scroll_into_view(&mut harness, |h| h.get_by_role(field));
    harness.get_by_role(field).click();
    harness.step();
    harness.event(Event::Text("the porch".into()));
    harness.step();
    key(&mut harness, Key::Escape, Modifiers::NONE);
    harness.run_steps(2);
    let note = |h: &Harness<'_, GausswerkApp>| {
        let data = &doc(h).layers()[0].plugin_data;
        // The example plugin's `NOTE_KEY`, as it's saved in projects.
        data.get("gausswerk.example-native/note").cloned()
    };
    assert_eq!(note(&harness).as_deref(), Some("the porch"));
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Edit Note")
    );
    assert!(harness.state().session.has_unsaved_changes());
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(note(&harness), None);
    key(&mut harness, Key::Y, Modifiers::COMMAND);

    check_height_filter(&mut harness);

    // Its file format: an XYZ point cloud imported as a layer of splats.
    let path = temp_path("points.xyz");
    std::fs::write(
        &path,
        "0 0 0 255 0 0
0.5 0.5 0
1 1 1 0 0 255
",
    )
    .unwrap();
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, path.clone(), LoadMode::Import);
    finish_files(&mut harness);
    let _ = std::fs::remove_file(&path);
    let d = doc(&harness);
    assert_eq!(
        d.splats().len(),
        10_003,
        "{}",
        harness.state().toasts.status
    );
    assert_eq!(
        d.layers().last().map(|l| l.name.as_str()),
        Some(path.file_stem().unwrap().to_str().unwrap())
    );
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(doc(&harness).splats().len(), 10_000);

    // Its mesh format: an OFF square imported as a mesh layer.
    let path = temp_path("square.off");
    std::fs::write(&path, "OFF\n4 1 0\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n4 0 1 2 3\n").unwrap();
    let layers = doc(&harness).layers().len();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, path.clone(), LoadMode::Import);
    finish_files(&mut harness);
    let _ = std::fs::remove_file(&path);
    let d = doc(&harness);
    assert_eq!(
        d.layers().len(),
        layers + 1,
        "{}",
        harness.state().toasts.status
    );
    let gw_core::LayerContent::Mesh(scene) = &d.layers()[layers].content else {
        panic!("not a mesh layer");
    };
    assert_eq!(scene.stats().triangles, 2);
    key(&mut harness, Key::Z, Modifiers::COMMAND);

    // Its menu item, by shortcut: half of those 5000.
    key(&mut harness, Key::T, Modifiers::ALT);
    harness.step();
    let kept = selected(&harness);
    assert!((2_200..2_800).contains(&kept), "kept {kept}");
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Halve Selection")
    );
}

/// The example's Height Filter panel: a WGSL rule run on the GPU, counting
/// without selecting, then selecting; values worked out per splat; colors
/// drawn by them; and a plane drawn in the scene while the command is open.
fn check_height_filter(harness: &mut Harness<'_, GausswerkApp>) {
    // The grid is the plane z = 0,
    // y from -1 to 1; the default up axis is -Y.
    open_panel(harness, "Height Filter");
    key(harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.get_by_label("Count above").click();
    settle(harness);
    harness.step();
    // Height 0 along -Y: the half with y < 0.
    harness.get_by_label("5\u{a0}000 splats above");
    assert_eq!(selected(harness), 0);
    harness.get_by_label("Select above Enter").click();
    settle(harness);
    assert_eq!(selected(harness), 5000);
    assert_eq!(
        harness.state().session.history().undo_name(),
        Some("Select Above Height")
    );
    for i in 0..10_000 {
        let y = doc(harness).splats().positions[i][1];
        assert_eq!(doc(harness).states()[i].is_selected(), y < 0.0, "{i}: {y}");
    }
    // Applied, the command panel folds to its header (with Close): a click
    // on the header beside Close unfolds it.
    let close = harness.get_by_label("Close Esc").rect();
    click_with(
        harness,
        PointerButton::Primary,
        egui::pos2(close.left() - 6.0, close.center().y),
        Modifiers::NONE,
    );
    harness.run_steps(3);
    // Per-splat values worked out on the GPU: the heights along -Y. Rows
    // of the grid are 2/99 apart, so the median is the row just above 0.
    harness.get_by_label("Measure heights").click();
    settle(harness);
    harness.run_steps(2);
    harness.get_by_label("10\u{a0}000 splats: lowest -1.000, median 0.010, highest 1.000");
    // Drawn: a ramp over those heights, blue at the lowest (y = 1, up being
    // -Y) to red at the highest. Without a selection, which stays tinted.
    key(harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.get_by_label("Color by height").click_accesskit();
    harness.run_steps(3);
    assert!(harness.state().session.shared.splat_colors.is_some());
    let color_at = |h: &mut Harness<'_, GausswerkApp>, y: f32| {
        let at = screen_pos(h, glam::Vec3::new(0.0, y, 0.0)) * h.ctx.pixels_per_point();
        let image = h.render().expect("render");
        image.get_pixel(at.x as u32, at.y as u32).0
    };
    let [r, _, b, _] = color_at(harness, -0.9);
    assert!(r > 100 && r > 3 * b, "high: {r}, {b}");
    let [r, _, b, _] = color_at(harness, 0.9);
    assert!(b > 100 && b > 3 * r, "low: {r}, {b}");
    // A panel's colors are a preview: they go when it closes, which undo
    // couldn't do, and come back when it opens, the box still ticked.
    close_command(harness, "gausswerk.example-native/height-filter");
    harness.run_steps(2);
    assert!(harness.state().session.shared.splat_colors.is_none());
    open_panel(harness, "Height Filter");
    harness.run_steps(2);
    assert!(harness.state().session.shared.splat_colors.is_some());
    harness.get_by_label("Color by height").click_accesskit();
    harness.run_steps(2);
    assert!(harness.state().session.shared.splat_colors.is_none());
    // The selection back, for the menu item below.
    key(harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(harness), 5000);
    // The height drawn in the scene: a see-through square on y = 0 across
    // the splats, with an opaque outline. The edge nearer the camera is in
    // front of the grid of splats, so it shows.
    harness.get_by_label("Show the plane").click_accesskit();
    harness.run_steps(3);
    let (_, radius) = gw_core::bounds::robust_bounds(&doc(harness).splats().positions).unwrap();
    let front = harness.state().camera.eye().z.signum() * radius;
    // Along the near edge, where nothing floats over it.
    let free = view_pixel(harness);
    let at = [0.0, 0.3, -0.3, 0.6, -0.6]
        .map(|x| {
            screen_pos(harness, glam::Vec3::new(x * radius, 0.0, front))
                * harness.ctx.pixels_per_point()
        })
        .into_iter()
        .find(|p| free(p.x as u32, p.y as u32))
        .expect("a point of the near edge in view");
    let image = harness.render().expect("render");
    let [r, g, b, _] = image.get_pixel(at.x as u32, at.y as u32).0;
    assert!(
        r > 200 && (130..230).contains(&g) && b < 120,
        "outline: {r}, {g}, {b}"
    );
    // Drawn only while the dialog is open.
    close_command(harness, "gausswerk.example-native/height-filter");
    harness.run_steps(2);
    let image = harness.render().expect("render");
    let [r, g, b, _] = image.get_pixel(at.x as u32, at.y as u32).0;
    assert!(
        !(r > 200 && (130..230).contains(&g) && b < 120),
        "outline still drawn: {r}, {g}, {b}"
    );
    open_panel(harness, "Height Filter");
    harness.get_by_label("Show the plane").click_accesskit();
    harness.run_steps(2);
    close_command(harness, "gausswerk.example-native/height-filter");
}

/// The example plugin's project format: a file of two layers and a camera
/// opens as a scene, and File → "Export scene as" offers it.
#[test]
fn the_example_project_format_opens_a_scene() {
    let mut harness = or_skip!(example_harness());
    let path = temp_path("scene.xyzs");
    let scene = "XYZ scene
camera 0 -2 5 0 0 0 +Z
layer Red
0 0 0 255 0 0
1 0 0 255 0 0
layer Blue
0 1 0 0 0 255
";
    std::fs::write(&path, scene).unwrap();
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .loader
        .load_path(&ctx, path.clone(), LoadMode::Open);
    finish_files(&mut harness);
    let _ = std::fs::remove_file(&path);
    let d = doc(&harness);
    let names: Vec<_> = d.layers().iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Red", "Blue"], "{}", harness.state().toasts.status);
    assert_eq!(d.splats().len(), 3);
    let app = harness.state();
    assert_eq!(app.camera.up, gw_render::UpAxis::PosZ);
    let eye = app.camera.eye();
    assert!(
        eye.abs_diff_eq(glam::Vec3::new(0.0, -2.0, 5.0), 1e-3),
        "{eye}"
    );
    // Not a Gausswerk project: Save Project asks where.
    assert!(app.project.path.is_none());
    assert!(!app.session.has_unsaved_changes());

    harness.get_by_label("File").click();
    harness.run_steps(2);
    harness.get_by_label("Export scene as");
    harness.get_by_label("XYZ scene…");
}
