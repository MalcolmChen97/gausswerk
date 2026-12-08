//! Generate and process tools (primitives, Fill Holes, Decimate, paint, crop, background
//! jobs), Measure, Level and Align, COLMAP captures and view jobs.

use super::*;
use gw_plugin_api::ActiveObject;

#[test]
fn primitives_are_fitted_to_the_selection_or_placed_in_view() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Select the left half of the grid: a flat patch in the z = 0 plane.
    rail_pick(&mut harness, "Box Select (Q)");
    harness.step();
    let view = harness.state().viewport.rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    let half = selected(&harness);
    let (min, max) = doc(&harness).selection_bounds().unwrap();

    open_panel(&mut harness, "Primitives");
    harness.get_by_label("Create Plane Enter").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    assert_eq!(d.layers()[1].name, "Plane");
    assert_eq!(d.active_layer(), 1);
    // Deselected, so the transform tools move the new layer.
    assert_eq!(selected(&harness), 0);
    let added = d.splats().len() - 10_000;
    assert!(added > 100, "{added}");
    // It lies in the selection: in the z = 0 plane, facing along Z, and
    // covering the selected patch.
    let layer = &d.layers()[1];
    let normal = layer.transform.rotation * glam::Vec3::Y;
    assert!(normal.z.abs() > 0.999, "{normal}");
    let world =
        gw_core::layer::extract_world(d, &(10_000..d.splats().len() as u32).collect::<Vec<_>>());
    let (mut lo, mut hi) = (glam::Vec3::INFINITY, glam::Vec3::NEG_INFINITY);
    for p in &world.positions {
        lo = lo.min((*p).into());
        hi = hi.max((*p).into());
    }
    assert!(lo.z.abs() < 1e-3 && hi.z.abs() < 1e-3, "{lo} {hi}");
    let tolerance = (max - min).max_element() * 0.05;
    assert!(
        lo.x > min.x - tolerance && hi.x < max.x + tolerance,
        "{lo} {hi} vs {min} {max}"
    );
    assert!(
        hi.x - lo.x > (max.x - min.x) * 0.9,
        "{lo} {hi} vs {min} {max}"
    );
    // Its texture comes from the gray grid.
    let color = gw_core::primitive::sh_dc_to_rgb(world.sh_dc[0]);
    assert!(
        (color - glam::Vec3::splat(0.5)).abs().max_element() < 0.05,
        "{color}"
    );
    assert_eq!(gpu_size(&harness).0, d.splats().len());
    shot(&mut harness, "40_plane");

    // With nothing selected, a box goes to the camera's target. (The
    // command opened again makes another rather than updating the plane.)
    harness.state_mut().show_panel("Primitives");
    harness.run_steps(2);
    harness.get_by_label("Box").click();
    harness.step();
    harness.get_by_label("Create Box Enter").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 3);
    let target = harness.state().camera.target;
    assert!(
        d.layers()[2]
            .transform
            .translation
            .abs_diff_eq(target, 1e-5)
    );
    shot(&mut harness, "41_box");

    // One undo step each.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    let d = doc(&harness);
    assert_eq!(d.splats().len(), 10_000);
    assert_eq!(d.layers().len(), 1);
    // The selection the plane was fitted to is back.
    assert_eq!(selected(&harness), half);

    // A mesh plane: a mesh layer of triangles, fitted to the selection too.
    // (The panel's buttons move as its options change: let it settle.)
    harness.get_by_label("Mesh").click();
    harness.run_steps(3);
    harness.get_by_label("Plane").click();
    harness.step();
    harness.get_by_label("Create Plane Enter").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    let scene = d.layers()[1].mesh_scene().expect("a mesh layer");
    assert_eq!(scene.stats().triangles, 2);
    assert_eq!(d.splats().len(), 10_000);
    let (lo, hi) = d.mesh_bounds(Some(1)).unwrap();
    assert!(lo.z.abs() < 1e-3 && hi.z.abs() < 1e-3, "{lo} {hi}");
    assert!(
        hi.x - lo.x > (max.x - min.x) * 0.9 && hi.x < max.x + tolerance,
        "{lo} {hi} vs {min} {max}"
    );
    shot(&mut harness, "42_mesh_plane");
}

#[test]
fn fill_holes_patches_the_selected_surface() {
    let Some(mut harness) = harness_with(holed_surface()) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let before = doc(&harness).splats().len();
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    open_panel(&mut harness, "Fill Holes");
    shot(&mut harness, "50_hole");
    harness.get_by_label("Fill holes Enter").click();
    harness.step();
    harness.step();
    finish_job(&mut harness);
    harness.step();
    // How it went is in a toast; the panel's header says it's applied.
    assert_eq!(harness.query_all_by_label_contains("Filled").count(), 1);
    let applied = format!("{} Fill Holes", gw_plugin_api::icons::CHECK);
    assert!(harness.query_by_label(&applied).is_some());

    let d = doc(&harness);
    assert_eq!(d.layers().len(), 2);
    assert_eq!(d.layers()[1].name, "Fill");
    let added: Vec<u32> = (before as u32..d.splats().len() as u32).collect();
    assert!(added.len() > 50, "{}", added.len());
    // Everything new is in the hole, on the surface, in the surface's color.
    let world = gw_core::layer::extract_world(d, &added);
    for (p, dc) in world.positions.iter().zip(&world.sh_dc) {
        assert!(
            p[0].abs() < 0.35 && p[1].abs() < 0.35 && p[2].abs() < 1e-3,
            "{p:?}"
        );
        let c = gw_core::primitive::sh_dc_to_rgb(*dc);
        assert!(
            (c - glam::Vec3::new(0.7, 0.5, 0.3)).abs().max_element() < 0.1,
            "{c}"
        );
    }
    // The selection stays for another try.
    assert_eq!(selected(&harness), before);
    assert_eq!(gpu_size(&harness).0, d.splats().len());
    shot(&mut harness, "51_filled");
    // Without the selection tint, to see how the patch blends in.
    key(&mut harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.step();
    shot(&mut harness, "52_filled_deselected");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(doc(&harness).splats().len(), before);
}

#[test]
fn background_jobs_block_edits_and_can_be_cancelled() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let run = |harness: &mut Harness<'_, GausswerkApp>,
               gate: std::sync::Arc<std::sync::Barrier>| {
        let handle = JobHandle::default();
        let work = move |progress: &gw_plugin_api::Progress| {
            let _ = progress.set(0.5);
            // Wait until the test has looked at the running job.
            gate.wait();
            progress.check()?;
            let all = Edit::Select {
                splats: Splats::All,
                mode: SelectionMode::Set,
            };
            Ok(JobOutput {
                message: "Done!".into(),
                ..JobOutput::edit("Select All", all)
            })
        };
        harness
            .state_mut()
            .frame_actions
            .push(ToolAction::RunJob(Job {
                name: "Test Job".into(),
                handle: handle.clone(),
                work: Box::new(work),
            }));
        // Started at the end of this frame, shown in the next.
        harness.step();
        harness.step();
        handle
    };
    // While it runs, edits wait and the top bar shows it.
    let handle = run(&mut harness, gate.clone());
    assert!(handle.is_running());
    harness.get_by_label("Test Job…");
    key(&mut harness, Key::A, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 0);
    // A second job is refused.
    let second = run(
        &mut harness,
        std::sync::Arc::new(std::sync::Barrier::new(1)),
    );
    assert!(matches!(second.outcome(), Some(JobOutcome::Failed(_))));
    gate.wait();
    finish_job(&mut harness);
    assert_eq!(handle.outcome(), Some(JobOutcome::Done("Done!".into())));
    assert_eq!(selected(&harness), doc(&harness).splats().len());
    assert_eq!(harness.state().status, "Done!");
    // And as a toast.
    harness.step();
    harness.get_by_label("Done!");

    // Cancelled: no edit.
    harness.state_mut().undo_document();
    let handle = run(&mut harness, gate.clone());
    harness.get_by_label("Cancel").click();
    harness.step();
    gate.wait();
    finish_job(&mut harness);
    assert_eq!(handle.outcome(), Some(JobOutcome::Cancelled));
    assert_eq!(selected(&harness), 0);
    assert_eq!(
        harness.state().toasts.texts(),
        ["Done!", "Test Job cancelled."]
    );
    shot(&mut harness, "toasts");
    // Each can be dismissed (nothing is selected, so these are the only ✕);
    // the oldest is on top.
    harness
        .get_all_by_label(icons::X)
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    harness.run_steps(2);
    assert_eq!(harness.state().toasts.texts(), ["Test Job cancelled."]);
}

/// With nothing selected, Decimate works on the active layer, which its
/// result line names; with the Scene active it waits for a layer.
#[test]
fn decimate_works_on_the_active_layer() {
    let Some(mut harness) = harness_with(splat_sphere(0.8, 2_000)) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut far = SplatCloud::with_capacity(4, 0);
    for k in 0..4 {
        far.positions.push([5.0 + k as f32 * 0.1, 5.0, 5.0]);
        far.scales.push([0.05f32.ln(); 3]);
        far.rotations.push([1.0, 0.0, 0.0, 0.0]);
        far.opacities.push(6.0);
        far.sh_dc.push([0.0; 3]);
    }
    let add = Edit::AddLayer {
        name: "Far".into(),
        content: NewLayer::Splats(far),
        settings: Vec::new(),
        select: false,
    };
    make_edit(&mut harness, "Add", add);
    harness.state_mut().set_active_layer(0);
    open_panel(&mut harness, "Decimate");
    let count = gw_plugin_kit::widgets::format_count;
    harness.get_by_label_contains(&format!(": {} splats → {}", count(2_000), count(1_000)));
    harness.state_mut().set_active_layer(1);
    harness.run_steps(2);
    harness.get_by_label("“Far”: 4 splats → 2");
    harness
        .state_mut()
        .frame_actions
        .push(ToolAction::SetActiveObject(ActiveObject::Scene));
    harness.run_steps(2);
    let button = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Decimate Enter");
    use egui_kittest::kittest::NodeT as _;
    assert!(button.accesskit_node().is_disabled());
}

#[test]
fn decimate_panel_merges_splats_and_undo_restores_them() {
    let Some(mut harness) = harness_with(splat_sphere(0.8, 20_000)) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    open_panel(&mut harness, "Decimate");
    shot(&mut harness, "decimate_dialog");
    let center = screen_pos(&harness, glam::Vec3::ZERO);
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Decimate Enter")
        .click();
    harness.step();
    harness.step();
    // Its settings can't change the run: disabled while it goes on.
    assert!(harness.state().jobs.running().is_some());
    let sliders = egui_kittest::kittest::By::new().role(egui::accesskit::Role::Slider);
    let sliders: Vec<_> = harness.query_all(sliders).collect();
    assert!(!sliders.is_empty());
    assert!(sliders.iter().all(|s| {
        use egui_kittest::kittest::NodeT as _;
        s.accesskit_node().is_disabled()
    }));
    // Its progress shows once: in the panel's header, where it was
    // started, not the top bar.
    let bars = egui_kittest::kittest::By::new().role(egui::accesskit::Role::ProgressIndicator);
    let bars: Vec<_> = harness.query_all(bars).map(|bar| bar.rect()).collect();
    let panel = harness.state().viewport.command_panel().expect("the panel");
    assert_eq!(bars.len(), 1);
    assert!(panel.contains_rect(bars[0]), "{bars:?} {panel:?}");
    shot(&mut harness, "decimate_running");
    // The header, by its icon and title (the instructions name the job too).
    let icon = harness
        .state_mut()
        .registry
        .panels_mut()
        .iter()
        .find(|p| p.title() == "Decimate")
        .map(|p| p.icon().to_owned())
        .expect("the Decimate panel");
    let header_label = format!("{icon} Decimate");
    // Folded, its header keeps the progress and takes the footer's Cancel,
    // which says what Escape does.
    harness.get_by_label(&header_label).click();
    harness.step();
    let header = harness.get_by_label(&header_label).rect();
    let bars = egui_kittest::kittest::By::new().role(egui::accesskit::Role::ProgressIndicator);
    let bars: Vec<_> = harness.query_all(bars).map(|bar| bar.rect()).collect();
    assert_eq!(bars.len(), 1);
    assert!(header.contains_rect(bars[0]), "{bars:?} {header:?}");
    let cancel = harness.get_by_label("Cancel Esc").rect();
    assert!(header.contains_rect(cancel), "{cancel:?} {header:?}");
    shot(&mut harness, "decimate_running_folded");
    finish_job(&mut harness);
    harness.step();
    let status = harness.state().status.clone();
    eprintln!("{status}");
    assert!(status.starts_with("Merged"), "{status}");
    // Refined by default, closer to the splats before merging after than
    // before: "Refined: a → b dB on views it wasn't trained on."
    let psnr: Vec<f64> = status
        .split_once("Refined: ")
        .map(|(_, r)| r.split(" dB").next().unwrap_or(""))
        .unwrap_or_else(|| panic!("not refined: {status}"))
        .split(" → ")
        .map(|v| v.parse().expect("a PSNR"))
        .collect();
    assert!(psnr[1] > psnr[0] + 1.0, "{status}");
    // Half the splats by default (fewer if training turned some
    // see-through), and the sphere still covers the middle.
    let live = doc(&harness).live_count();
    assert!((9_900..=10_000).contains(&live), "{live}");
    shot(&mut harness, "70_decimated_sphere");
    assert!(is_red(pixel_at(&mut harness, center)));

    harness.state_mut().undo_document();
    harness.step();
    assert_eq!(doc(&harness).live_count(), 20_000);
}

/// Decimates a real splat scene and compares views before and after:
/// `GAUSSWERK_TEST_SPLATS=scene.spz cargo test --release -p gausswerk -- --ignored real_splats_decimate --nocapture`.
/// Optional: `GAUSSWERK_TEST_SHARE` (0.1), `GAUSSWERK_TEST_COLOR` (color detail, 2),
/// `GAUSSWERK_TEST_ZOOM` (camera distance factor, 1), `GAUSSWERK_TEST_TARGET`
/// (`x,y,z`, the point the views orbit), `GAUSSWERK_TEST_PITCH` (radians, 0),
/// `GAUSSWERK_TEST_YAWS` (`a,b,..` in radians: the views, `0,1.6,3.14` by default),
/// `GAUSSWERK_TEST_SHOTS=<dir>` saves the views, `GAUSSWERK_TEST_REFINE=1`
/// decimates through the panel, refining (its default), rather than merging
/// alone.
///
/// PSNR is over the pixels either image shows splats in, so empty background
/// doesn't count.
#[test]
#[ignore = "needs GAUSSWERK_TEST_SPLATS"]
fn real_splats_decimate() {
    let Ok(path) = std::env::var("GAUSSWERK_TEST_SPLATS") else {
        eprintln!("GAUSSWERK_TEST_SPLATS not set");
        return;
    };
    let env =
        |name: &str, default: f32| std::env::var(name).map_or(default, |v| v.parse().expect(name));
    let list = |name: &str| -> Option<Vec<f32>> {
        let v = std::env::var(name).ok()?;
        Some(
            v.split(',')
                .map(|x| x.trim().parse().expect(name))
                .collect(),
        )
    };
    let imported = gw_io::read_any(&path, &std::fs::read(&path).unwrap()).unwrap();
    // The background (a gradient), from a view of nothing.
    let background = {
        let Some(mut empty) = harness_with(SplatCloud::default()) else {
            return;
        };
        empty.render().expect("render")
    };
    let Some(mut harness) = harness_with(imported.cloud) else {
        return;
    };
    let camera = &mut harness.state_mut().camera;
    camera.distance *= env("GAUSSWERK_TEST_ZOOM", 1.0);
    camera.pitch = env("GAUSSWERK_TEST_PITCH", 0.0);
    if let Some(t) = list("GAUSSWERK_TEST_TARGET") {
        camera.target = glam::Vec3::new(t[0], t[1], t[2]);
    }
    eprintln!("target {}, distance {}", camera.target, camera.distance);
    let views = list("GAUSSWERK_TEST_YAWS").unwrap_or(vec![0.0, 1.6, std::f32::consts::PI]);
    let shoot = |harness: &mut Harness<'_, GausswerkApp>, what: &str| {
        let mut images = Vec::new();
        for (k, yaw) in views.iter().enumerate() {
            harness.state_mut().camera.yaw = *yaw;
            harness.step();
            shot(harness, &format!("decimate_{k}_{what}"));
            images.push(harness.render().expect("render"));
        }
        images
    };
    let before = shoot(&mut harness, "before");

    let share = env("GAUSSWERK_TEST_SHARE", 0.1);
    let settings = gw_op_decimate::DecimateSettings {
        budget: gw_op_decimate::Budget::Share(share),
        color_detail: env("GAUSSWERK_TEST_COLOR", 2.0),
    };
    let t = std::time::Instant::now();
    if std::env::var("GAUSSWERK_TEST_REFINE").is_ok_and(|v| v == "1") {
        open_panel(&mut harness, "Decimate");
        set_drag_value(&mut harness, 50.0, share * 100.0);
        set_drag_value(&mut harness, 2.0, settings.color_detail);
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Decimate Enter")
            .click();
        harness.run_steps(2);
        // A real scene's refine takes longer than `finish_job` waits.
        while harness.state().jobs.running().is_some() {
            harness.step();
        }
        harness.step();
        eprintln!("{:.2?}: {}", t.elapsed(), harness.state().status);
        close_dialog(&mut harness, "Decimate");
        // The job's notice lies over the viewport the views are measured in.
        let notices: Vec<String> = harness
            .state()
            .toasts
            .texts()
            .into_iter()
            .map(String::from)
            .collect();
        for notice in notices {
            harness.state_mut().toasts.dismiss(&notice);
        }
        harness.step();
    } else {
        let source = gw_op_decimate::DecimateSource::gather(doc(&harness)).unwrap();
        let command = source.decimate(&settings, &Default::default()).unwrap();
        eprintln!(
            "{:.2?}: {} → {} splats",
            t.elapsed(),
            command.decimated(),
            command.kept()
        );
        let named = gw_core::Named::new("Decimate", command.edit(), doc(&harness));
        assert!(harness.state_mut().apply_edit(named));
    }
    let after = shoot(&mut harness, "after");

    // PSNR over the viewport's scene pixels, per view and over all.
    let view = harness.state().viewport.rect * harness.ctx.pixels_per_point();
    let empty = |p: [u8; 4], x, y| {
        let b = background.get_pixel(x, y).0;
        (0..3).all(|c| p[c].abs_diff(b[c]) <= 2)
    };
    let psnr = |sum: f64, n: usize| 10.0 * (255.0f64.powi(2) / (sum / n as f64)).log10();
    let (mut total, mut count) = (0.0f64, 0usize);
    for (k, (a, b)) in before.iter().zip(&after).enumerate() {
        let (mut sum, mut n) = (0.0f64, 0usize);
        for (x, y, p) in a.enumerate_pixels() {
            let q = b.get_pixel(x, y);
            if !view.contains(pos2(x as f32 + 0.5, y as f32 + 0.5))
                || empty(p.0, x, y) && empty(q.0, x, y)
            {
                continue;
            }
            for c in 0..3 {
                let d = f64::from(p.0[c]) - f64::from(q.0[c]);
                sum += d * d;
            }
            n += 3;
        }
        eprintln!("view {k}: {:.2} dB over {} pixels", psnr(sum, n), n / 3);
        total += sum;
        count += n;
    }
    eprintln!("all views: {:.2} dB", psnr(total, count));
}

/// Types `value` into the drag value showing `now` (a slider's): focused,
/// it selects its text, so the typing replaces it.
fn set_drag_value(harness: &mut Harness<'_, GausswerkApp>, now: f32, value: f32) {
    let shows = |node: &egui_kittest::Node<'_>| {
        node.value()
            .and_then(|v| v.split_whitespace().next()?.parse::<f32>().ok())
            .is_some_and(|v| (v - now).abs() < 1e-3)
    };
    harness
        .get_all_by_role(egui::accesskit::Role::SpinButton)
        .find(|node| shows(node))
        .unwrap_or_else(|| panic!("no drag value shows {now}"))
        .focus();
    harness.step();
    harness
        .get_all_by_role(egui::accesskit::Role::SpinButton)
        .find(|node| shows(node))
        .expect("still there")
        .type_text(&value.to_string());
    harness.step();
    key(harness, Key::Enter, Modifiers::NONE);
    harness.step();
}

/// Display color (view-independent) of the grid splat nearest (x, y).
fn grid_color(harness: &Harness<'_, GausswerkApp>, x: f32, y: f32) -> glam::Vec3 {
    let index = |v: f32| ((v + 1.0) * 0.5 * 99.0).round() as usize;
    let i = index(y) * 100 + index(x);
    gw_core::primitive::sh_dc_to_rgb(doc(harness).splats().sh_dc[i])
}

/// The center of the grid splat nearest (x, y). A one-point stroke on the
/// Surface depth limit takes the surface at its center pixel only, and the
/// gaps between the grid's splats have none (see the roadmap, Selection).
fn grid_point(x: f32, y: f32) -> glam::Vec3 {
    let snap = |v: f32| ((v + 1.0) * 0.5 * 99.0).round() / 99.0 * 2.0 - 1.0;
    glam::Vec3::new(snap(x), snap(y), 0.0)
}

/// Viewport pixels clearly greener than they are red.
fn green_pixels(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let image = harness.render().expect("render");
    let in_view = view_pixel(harness);
    image
        .enumerate_pixels()
        .filter(|&(x, y, p)| in_view(x, y) && i32::from(p.0[1]) > i32::from(p.0[0]) + 15)
        .count()
}

#[test]
fn paint_brush_recolors_previews_and_picks_up_colors() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let gray = glam::Vec3::splat(0.5);
    let paint = gw_core::paint::Paint::default();
    harness.get_by_label("Paint (P)").click();
    harness.step();
    assert_eq!(green_pixels(&mut harness), 0);

    // While the stroke is drawn, the hit splats are shown painted.
    let a = screen_pos(&harness, glam::Vec3::new(-0.6, 0.0, 0.0));
    let b = screen_pos(&harness, glam::Vec3::new(0.6, 0.0, 0.0));
    press_and_move(&mut harness, a, b);
    assert!(green_pixels(&mut harness) > 100);
    assert_eq!(grid_color(&harness, 0.0, 0.0), gray, "not painted yet");
    release(&mut harness, b);
    settle(&mut harness);
    shot(&mut harness, "paint_1_stroke");

    // On the stroke: at full brush weight; far off it: untouched.
    let expected = gray.lerp(paint.color, paint.strength);
    let center = grid_color(&harness, 0.0, 0.0);
    assert!(center.abs_diff_eq(expected, 1e-3), "{center}");
    assert_eq!(grid_color(&harness, 0.0, 0.8), gray);
    assert_eq!(grid_color(&harness, 0.9, 0.0), gray);
    // The soft edge: some splats painted part way.
    let column: Vec<f32> = (0..20)
        .map(|k| grid_color(&harness, 0.0, k as f32 * 0.01).x)
        .collect();
    assert!(
        column.iter().any(|&r| r > expected.x + 0.01 && r < 0.49),
        "{column:?}"
    );
    assert!(green_pixels(&mut harness) > 100);

    // With a selection, only selected splats get paint. (The box takes the
    // half with x > 0: the camera looks at the grid from behind.)
    rail_pick(&mut harness, "Box Select (Q)");
    harness.step();
    let view = harness.state().viewport.rect;
    drag(
        &mut harness,
        pos2(view.left() + 5.0, view.top() + 5.0),
        pos2(view.center().x, view.bottom() - 5.0),
    );
    assert!(selected(&harness) > 1000);
    harness.get_by_label("Paint (P)").click();
    harness.step();
    let painted = grid_color(&harness, 0.3, 0.0);
    let unselected = grid_color(&harness, -0.3, 0.0);
    drag(&mut harness, a, b);
    assert!(
        grid_color(&harness, 0.3, 0.0).abs_diff_eq(painted.lerp(paint.color, paint.strength), 1e-3)
    );
    assert_eq!(grid_color(&harness, -0.3, 0.0), unselected);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&harness), 0);

    // Ctrl + click picks up the gray far from the stroke; painting with it
    // takes the stroke back toward gray.
    set_modifiers(&mut harness, Modifiers::COMMAND);
    // (Picking up looks at the surface: on a splat, not between two.)
    let far = screen_pos(&harness, grid_point(0.0, 0.8));
    drag(&mut harness, far, far);
    set_modifiers(&mut harness, Modifiers::NONE);
    assert_eq!(
        grid_color(&harness, 0.0, 0.8),
        gray,
        "picking up paints nothing"
    );
    drag(&mut harness, a, b);
    let center = grid_color(&harness, 0.0, 0.0);
    let regrayed = expected.lerp(gray, paint.strength);
    assert!(center.abs_diff_eq(regrayed, 1e-3), "{center}");

    // Undo takes both strokes back exactly.
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert!(
        doc(&harness)
            .splats()
            .sh_dc
            .iter()
            .all(|&dc| dc == [0.0; 3])
    );

    // Opacity alone, toward 0: a soft eraser. The preview fades the stroke.
    // The options bar's "Color" checkbox (panels have "Color" labels too).
    let recolor = egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::CheckBox)
        .label("Color");
    harness.get(recolor).click();
    // Opacity is in the options bar's popup; the button opens and closes it.
    // The test window is narrow: the bar has to be scrolled to the button.
    // Scrolling is animated.
    harness.get_by_label("More options").scroll_to_me();
    for _ in 0..30 {
        harness.step();
    }
    harness.get_by_label("More options").click();
    // A popup's first frame only sizes it.
    harness.step();
    harness.step();
    harness.get_by_label("Change opacity").click();
    harness.step();
    harness.get_by_label("More options").click();
    harness.step();
    let shown = lit_pixels(&mut harness);
    press_and_move(&mut harness, a, b);
    let fading = lit_pixels(&mut harness);
    assert!(fading < shown - 100, "{fading} of {shown}");
    release(&mut harness, b);
    settle(&mut harness);
    shot(&mut harness, "paint_2_fade");
    assert_eq!(harness.state().history.undo_name(), Some("Fade"));
    let opacity = |harness: &Harness<'_, GausswerkApp>, x: f32, y: f32| {
        let index = |v: f32| ((v + 1.0) * 0.5 * 99.0).round() as usize;
        let o = doc(harness).splats().opacities[index(y) * 100 + index(x)];
        1.0 / (1.0 + (-o).exp())
    };
    let full = 1.0 / (1.0 + (-3.0f32).exp());
    assert!((opacity(&harness, 0.0, 0.0) - full * (1.0 - paint.strength)).abs() < 1e-4);
    assert_eq!(opacity(&harness, 0.0, 0.8), full);
    assert_eq!(grid_color(&harness, 0.0, 0.0), gray, "color untouched");
    assert!(lit_pixels(&mut harness) < shown - 100);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    assert!((opacity(&harness, 0.0, 0.0) - full).abs() < 1e-6);
}

/// A COLMAP model of the grid: 8 pinhole cameras on two rings in front of and
/// behind it, looking at its middle, and sparse points on its splats.
fn write_grid_capture(dir: &std::path::Path) {
    use glam::{DMat3, DQuat, DVec2, DVec3};
    use gw_core::capture::{Lens, Pose, SparsePoints, View};
    let look_at_origin = |c: DVec3| {
        let z = (-c).normalize();
        let x = z.cross(DVec3::Y).normalize();
        let y = z.cross(x);
        // Rows of the world-to-camera rotation are the camera's axes.
        let rotation = DQuat::from_mat3(&DMat3::from_cols(x, y, z).transpose());
        Pose {
            rotation,
            translation: -(rotation * c),
        }
    };
    let views = (0..8)
        .map(|k| {
            let a = k as f64 * std::f64::consts::FRAC_PI_2;
            let side = if k < 4 { 0.6 } else { -0.6 };
            View {
                name: format!("{k}.jpg"),
                lens: 0,
                pose: look_at_origin(DVec3::new(0.8 * a.cos(), 0.8 * a.sin(), side)),
                observed: (0..400).collect(),
                depth: None,
                normal: None,
                anchor: None,
            }
        })
        .collect();
    let positions: Vec<Vec3> = grid_cloud()
        .positions
        .iter()
        .step_by(25)
        .map(|&p| Vec3::from(p))
        .collect();
    let n = positions.len();
    let model = gw_io::colmap::Model {
        lenses: vec![Lens::pinhole(
            64,
            48,
            DVec2::splat(50.0),
            DVec2::new(32.0, 24.0),
        )],
        views,
        points: SparsePoints {
            positions,
            colors: vec![[200; 3]; n],
            errors: vec![0.5; n],
            tracks: vec![4; n],
        },
    };
    let files = gw_io::colmap::write_model_txt(&model);
    let sparse = dir.join("sparse").join("0");
    std::fs::create_dir_all(&sparse).unwrap();
    std::fs::write(sparse.join("cameras.txt"), files.cameras).unwrap();
    std::fs::write(sparse.join("images.txt"), files.images).unwrap();
    std::fs::write(sparse.join("points3D.txt"), files.points).unwrap();
}

/// Attaches the capture in `dir` to the active layer as File → Attach
/// Capture does, answering its folder dialog with `dir`.
fn attach_capture(harness: &mut Harness<'_, GausswerkApp>, dir: &std::path::Path) {
    let dir = dir.to_owned();
    harness.state_mut().pickers.folder = Box::new(move |_| Some(dir.clone()));
    harness
        .state_mut()
        .run_menu_item("Attach Capture (COLMAP)…");
    harness.step();
    finish_job(harness);
}

/// Pixels in the frustums' amber.
fn amber_pixels(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let image = harness.render().expect("render");
    image
        .pixels()
        .filter(|p| p[0] > 150 && p[1] > 100 && p[0] as i32 - p[2] as i32 > 80)
        .count()
}

#[test]
fn a_capture_attaches_shows_its_cameras_and_undoes() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("gw_app_capture_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_grid_capture(&dir);
    let before = amber_pixels(&mut harness);

    attach_capture(&mut harness, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    let capture = doc(&harness).layers()[0].capture.clone().expect("attached");
    assert_eq!(capture.views.len(), 8);
    assert!(
        capture.alignment.is_some_and(|a| a.is_good()),
        "{:?}",
        capture.alignment
    );
    assert!(
        harness.state().status.starts_with("8 cameras (PINHOLE)"),
        "{}",
        harness.state().status
    );
    harness.step();
    shot(&mut harness, "capture_cameras");
    let with = amber_pixels(&mut harness);
    assert!(with > before + 100, "{before} → {with}");

    // The splats' depth seen from the capture's views (no priors to
    // compare with), from the Capture panel: a view job, then summed up.
    open_panel(&mut harness, "Capture");
    scroll_into_view(&mut harness, |h| h.get_by_label("Compare depth"));
    harness.get_by_label("Compare depth").click();
    harness.run_steps(2);
    finish_job(&mut harness);
    let report = harness.state().status.clone();
    assert!(report.starts_with("Depth from 8 views"), "{report}");
    assert!(!report.contains("priors"), "{report}");
    harness.step();
    // In the panel and a toast.
    let shown = harness.query_all_by_label_contains("Depth from 8 views");
    assert_eq!(shown.count(), 2);

    shot(&mut harness, "capture_panel");
    // Hidden from the panel, then the attach is undone.
    harness.get_by_label("Show cameras").click();
    harness.run_steps(2);
    assert!(amber_pixels(&mut harness) <= before + 10);
    harness.get_by_label("Show cameras").click();
    harness.run_steps(2);
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(doc(&harness).layers()[0].capture.is_none());
    assert!(amber_pixels(&mut harness) <= before + 10);
}

#[test]
fn view_jobs_render_the_capture_then_run_with_the_maps() {
    use gw_core::capture::depth::ViewMap;
    use gw_io::capture::{CaptureViews, MapSize, PriorKinds, ViewPick};
    use gw_plugin_api::{JobError, Span, ViewImage, ViewJob, ViewOutput, ViewRequest, ViewSink};

    /// Keeps each view's map, then checks them all. A sink written by hand
    /// (`run_view_job` makes one from two closures).
    struct Maps {
        views: CaptureViews,
        maps: Vec<Option<ViewMap>>,
        record: Arc<std::sync::Mutex<Option<Vec<usize>>>>,
    }

    impl ViewSink for Maps {
        fn view(&mut self, index: usize, image: ViewImage) {
            self.maps[index] = Some(self.views.map(index, image));
        }

        fn finish(self: Box<Self>, progress: Span<'_>) -> Result<JobOutput, JobError> {
            let maps = self.maps.into_iter().map(Option::unwrap).collect();
            let maps = self.views.finish(maps, progress.span(0.0, 0.5))?;
            progress.set(1.0)?;
            assert!(maps.views.iter().all(|v| v.prior.is_empty()));
            assert!(maps.views.iter().all(|v| v.normals.is_empty()));
            assert_eq!((maps.priors_dropped, maps.normals_dropped), (0, 0));
            let solid: Vec<usize> = maps.views.iter().map(|v| v.solid_pixels()).collect();
            *self.record.lock().unwrap() = Some(solid);
            Ok(JobOutput {
                message: "rendered".into(),
                ..Default::default()
            })
        }
    }

    // Opaque splats: the grid with splats as wide as their spacing.
    let mut cloud = grid_cloud();
    for s in &mut cloud.scales {
        *s = [0.02f32.ln(); 3];
    }
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("gw_app_view_job_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_grid_capture(&dir);
    attach_capture(&mut harness, &dir);
    let _ = std::fs::remove_dir_all(&dir);

    let layer = &doc(&harness).layers()[0];
    // The capture has no priors: the maps come without.
    let views = CaptureViews::new(
        layer.capture.clone().unwrap(),
        &layer.transform,
        MapSize::Cell(0.02),
        ViewPick::All,
        PriorKinds {
            depth: true,
            normals: true,
        },
    );
    let seen = Arc::new(std::sync::Mutex::new(None));
    let request = ViewRequest::new(views.cameras(), ViewOutput::Depth);
    let job = ViewJob {
        name: "Views".into(),
        handle: JobHandle::default(),
        sink: Box::new(Maps {
            maps: vec![None; request.cameras.len()],
            views,
            record: Arc::clone(&seen),
        }),
        request,
    };
    harness.state_mut().run_view_job(job);
    finish_job(&mut harness);
    assert_eq!(harness.state().status, "rendered");
    let solid = seen.lock().unwrap().take().expect("the work ran");
    assert_eq!(solid.len(), 8);
    // Every camera looks at the grid from 0.8 away; it fills much of the view.
    assert!(solid.iter().all(|&n| n > 100), "{solid:?}");
}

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
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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

    open_panel(&mut harness, "Placement");
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    harness.get_by_label("Level Scene").scroll_to_me();
    harness.step();
    harness.get_by_label("Floor at height 0").click();
    harness.step();
    harness.get_by_label("Level Scene").click();
    harness.step();
    harness.step();
    assert!(spread(&harness) < 1e-3, "{}", spread(&harness));
    let t = doc(&harness).layers()[0].transform;
    assert!(t.translation.y.abs() < 1e-4, "{}", t.translation);
    harness.get_by_label("Turned by 10.00°");
    // With the patch still selected, the layer's own transform shows too.
    harness.get_by_label_contains("Layer “test”: position");

    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
}

/// Clicks the Measure tool's Set length, scrolled into view first: the
/// options bar scrolls when it's too narrow for them all.
fn click_set_length(harness: &mut Harness<'_, GausswerkApp>) {
    harness.get_by_label("Set length").scroll_to_me();
    for _ in 0..4 {
        harness.step();
    }
    harness.get_by_label("Set length").click();
}

#[test]
fn measure_and_set_length_scale_the_scene() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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
    harness.step();
    assert!(harness.query_by_label_contains("ΔX 0.5").is_none());
    click_and_pick(&mut harness, b, Modifiers::NONE);
    harness.get_by_label_contains("ΔX 0.5");
    click_set_length(&mut harness);
    harness.step();
    harness.step();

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

/// Keep makes the tool's measurement an object: listed, active, with its
/// section; its points drag along the surface, and it's deleted from its
/// menu.
#[test]
fn a_kept_measurement_is_an_object_with_handles() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::U, Modifiers::NONE);
    let a = screen_pos(&harness, glam::Vec3::new(-0.25, 0.0, 0.0));
    let b = screen_pos(&harness, glam::Vec3::new(0.25, 0.0, 0.0));
    click_and_pick(&mut harness, a, Modifiers::NONE);
    click_and_pick(&mut harness, b, Modifiers::NONE);
    harness.get_by_label("Keep").scroll_to_me();
    harness.run_steps(4);
    harness.get_by_label("Keep").click();
    harness.run_steps(2);
    let kept = doc(&harness).measurements().to_vec();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].name, "Distance 1");
    assert!(
        (kept[0].length() - 0.5).abs() < 0.02,
        "{}",
        kept[0].length()
    );
    assert_eq!(
        harness.state().shared.active_object,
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
    harness.step();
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
        harness.state().shared.active_object,
        Some(ActiveObject::Layer(0))
    );
    // Picking the measurement clears the selection, as picking a part does.
    harness.get_by_label_contains("Distance 1").click();
    harness.run_steps(2);
    assert_eq!(selected(&harness), 0);
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::Measurement(0))
    );
    // Move has no gizmo for it, and leaves the layer alone.
    key(&mut harness, Key::W, Modifiers::NONE);
    harness.step();
    harness.get_by_label_contains("A measurement isn't moved");
    let center = screen_pos(&harness, pivot(&harness));
    drag(
        &mut harness,
        center + egui::vec2(-50.0, 0.0),
        center + egui::vec2(-110.0, 0.0),
    );
    assert_eq!(doc(&harness).layers()[0].transform, gw_core::Trs::IDENTITY);
    assert_eq!(
        harness.state().shared.active_object,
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
        harness.state().shared.active_object,
        Some(ActiveObject::Measurement(0))
    );
    // Gone from the document, the active object falls back to the layer.
    assert_eq!(
        crate::app::shared::Shared::active_object(
            harness.state().shared.active_object,
            doc(&harness)
        ),
        ActiveObject::Layer(0)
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
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::U, Modifiers::NONE);
    let mode = egui_kittest::kittest::By::new()
        .role(egui::accesskit::Role::ComboBox)
        .value("Distance");
    harness.get(mode).click();
    harness.run_steps(2);
    harness.get_by_label("From plane").click();
    harness.step();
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
    harness.step();
    harness.step();
    let t = doc(&harness).layers()[0].transform;
    assert!((t.scale.x - 1.0 / 0.3).abs() < 0.01, "{}", t.scale);
    // (The bar shows what the tool worked out the frame before.)
    harness.step();
    harness.get_by_label_contains("Last distance: 1.000 m");

    // Kept, it's the plane and the point, scaled with the scene.
    harness.get_by_label("Keep").click();
    harness.run_steps(2);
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
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    open_panel(&mut harness, "Units");
    harness.get_by_label("Not set");
    let set = Edit::SetUnits {
        per_meter: Some(2.0),
    };
    make_edit(&mut harness, "Set Units", set);
    harness.run_steps(2);
    harness.get_by_label("1 unit = 50.0 cm");
    harness.get_by_label("Reset Units per meter").click();
    harness.run_steps(2);
    assert_eq!(doc(&harness).units_per_meter(), None);
    harness.get_by_label("Not set");
}

#[test]
fn walk_scale_is_recorded_in_the_document() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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
    let Some(mut harness) = harness_with(cloud) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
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

#[test]
fn crop_volumes_hide_cut_splats_everywhere_and_apply_deletes_them() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let all_lit = lit_pixels(&mut harness);
    // Crop (C) adds a box around the layer and makes it the active object,
    // listed under its layer, with its Volume section; the tool stays.
    key(&mut harness, Key::C, Modifiers::NONE);
    harness.step();
    harness.step();
    let crop = doc(&harness).layers()[0].crop.clone().expect("a crop");
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::CropVolume {
            layer: 0,
            volume: 0
        })
    );
    assert_eq!(
        harness.state_mut().active_tool_name().as_deref(),
        Some("Box Select")
    );
    // Its row under the layer, and its header under the outliner.
    assert_eq!(harness.query_all_by_label_contains("Crop box").count(), 2);
    harness.get_by_label("Volume");
    // Around the whole grid: nothing cut yet.
    assert_eq!(gw_core::layer::flatten(doc(&harness)).len(), 10_000);

    // Drag the +X face's dot to the middle: the half with x > 0 is cut. The
    // press is the handle's, not Box Select's.
    let face = crop.volumes[0]
        .volume
        .matrix()
        .transform_point3(glam::Vec3::X);
    let middle = glam::Vec3::new(0.0, face.y, face.z);
    let (from, to) = (screen_pos(&harness, face), screen_pos(&harness, middle));
    drag(&mut harness, from, to);
    harness.step();
    assert_eq!(selected(&harness), 0);
    let crop = doc(&harness).layers()[0]
        .crop
        .clone()
        .expect("still a crop");
    assert!(crop.keeps(glam::Vec3::new(-0.5, 0.0, 0.0)));
    assert!(!crop.keeps(glam::Vec3::new(0.5, 0.0, 0.0)));
    let kept = gw_core::layer::flatten(doc(&harness)).len();
    assert!((4500..=5500).contains(&kept), "export keeps {kept}");
    shot(&mut harness, "crop_volume");

    // Drawn: about half the pixels.
    let lit = lit_pixels(&mut harness);
    assert!(
        lit * 10 > all_lit * 4 && lit * 10 < all_lit * 6,
        "{lit} of {all_lit} lit"
    );
    // Select all (CPU) and a box over the whole view (GPU) both skip the cut.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    assert_eq!(selected(&harness), kept);
    key(&mut harness, Key::Escape, Modifiers::NONE);
    let boxed = box_select_view(&mut harness);
    assert!(boxed.abs_diff(kept) < 100, "box selected {boxed} of {kept}");
    // Picking (focus) finds nothing on the cut half.
    let cut = screen_pos(&harness, glam::Vec3::new(0.5, 0.2, 0.0));
    click_with(&mut harness, PointerButton::Primary, cut, Modifiers::ALT);
    assert!(
        harness.state().status.contains("Nothing solid"),
        "{}",
        harness.state().status
    );

    // Its eye turns it off without losing it.
    harness.get_by_label("On").click();
    harness.step();
    assert_eq!(gw_core::layer::flatten(doc(&harness)).len(), 10_000);
    harness.get_by_label("On").click();
    harness.step();
    assert_eq!(gw_core::layer::flatten(doc(&harness)).len(), kept);

    // Selecting handed the active object back to the layer: the volume's
    // row picks it again. Apply this volume, in its ⋯: the cut splats are
    // deleted, the volume is gone and its layer is the active object; undo
    // restores both.
    harness.get_by_label_contains("Crop box").click();
    harness.run_steps(2);
    open_layer_menu(&mut harness);
    harness.get_by_label("Apply this volume").click();
    harness.step();
    harness.step();
    let d = doc(&harness);
    assert!(d.layers()[0].crop.is_none());
    assert_eq!(d.live_count(), kept);
    assert!(matches!(
        harness.state().shared.active_object,
        None | Some(ActiveObject::Layer(0))
    ));
    harness.get_by_label_contains("Deleted");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    let d = doc(&harness);
    assert!(d.layers()[0].crop.is_some());
    assert_eq!(d.live_count(), 10_000);

    a_second_volume_cuts_a_hole(&mut harness, kept, lit);
}

/// Crop fitted to the selection clears it, so Move's gizmo then moves the
/// new volume, not the splats; the volume has no gizmo of its own.
#[test]
fn crop_uses_up_the_selection_and_move_moves_the_volume() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    assert_eq!(selected(&harness), 10_000);
    key(&mut harness, Key::C, Modifiers::NONE);
    harness.run_steps(2);
    assert_eq!(selected(&harness), 0);
    assert_eq!(harness.state().history.undo_name(), Some("Add Crop Volume"));

    key(&mut harness, Key::W, Modifiers::NONE);
    harness.run_steps(2);
    let before = doc(&harness).layers()[0]
        .crop
        .clone()
        .expect("a crop")
        .volumes[0]
        .volume;
    let placed = doc(&harness).layers()[0].transform.matrix();
    let center = placed.transform_point3(before.translation);
    let at = screen_pos(&harness, center);
    let up = (screen_pos(&harness, center + glam::Vec3::Y * 0.1) - at).normalized();
    // Mid-drag, the volume's outline and dots follow the gizmo.
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(egui::Event::PointerMoved(at + up * 50.0));
    harness.step();
    harness.event(press(at + up * 50.0, true));
    harness.step();
    for k in 1..=4 {
        harness.event(egui::Event::PointerMoved(
            at + up * (50.0 + 15.0 * k as f32),
        ));
        harness.step();
    }
    shot(&mut harness, "crop_volume_moving");
    harness.event(press(at + up * 110.0, false));
    settle(&mut harness);
    shot(&mut harness, "crop_volume_moved");
    let after = doc(&harness).layers()[0]
        .crop
        .clone()
        .expect("a crop")
        .volumes[0]
        .volume;
    let moved = after.translation - before.translation;
    assert!(
        moved.y > 0.05 && moved.x.abs() < 1e-4 && moved.z.abs() < 1e-4,
        "expected a move along +Y: {moved}"
    );
    assert!(after.scale.abs_diff_eq(before.scale, 1e-4));
    assert_eq!(
        harness.state().history.undo_name(),
        Some("Move Crop Volume")
    );
    assert_eq!(doc(&harness).live_count(), 10_000);

    // Selecting splats lets go of the volume, for its layer: Move then
    // moves the selection, and the volume's handles go.
    key(&mut harness, Key::A, Modifiers::COMMAND);
    harness.step();
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::Layer(0))
    );
    // Picking the volume selects it instead of the splats; undo brings
    // them back, and lets go of it again.
    harness.get_by_label_contains("Crop box").click();
    harness.run_steps(2);
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::CropVolume {
            layer: 0,
            volume: 0
        })
    );
    assert_eq!(selected(&harness), 0, "picking it clears the selection");
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(selected(&harness) > 0);
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::Layer(0))
    );
    // So does selecting nothing.
    harness.step();
    harness.get_by_label_contains("Crop box").click();
    harness.run_steps(2);
    key(&mut harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.step();
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::Layer(0))
    );
}

/// A cutting volume added around the selection clears it before it cuts:
/// changing the volume later shows nothing selected. Fit to selection, in
/// a volume's menu in the outliner, leaves the selection and the active
/// layer be.
#[test]
fn a_cut_volume_fits_from_its_menu_and_hides_no_selection() {
    let Some(mut harness) = harness() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let select_box = |harness: &mut Harness<'_, GausswerkApp>, lo: f32, hi: f32| {
        let a = screen_pos(harness, glam::Vec3::new(lo, lo, 0.0));
        let b = screen_pos(harness, glam::Vec3::new(hi, hi, 0.0));
        drag(harness, a, b);
        settle(harness);
        selected(harness)
    };
    // A box keeping the layer, then a cut around a patch in the middle.
    key(&mut harness, Key::C, Modifiers::NONE);
    harness.run_steps(2);
    assert!(select_box(&mut harness, -0.3, 0.3) > 0);
    key(&mut harness, Key::C, Modifiers::NONE);
    harness.run_steps(2);
    assert_eq!(selected(&harness), 0);
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::CropVolume {
            layer: 0,
            volume: 1
        })
    );
    // As a sphere it cuts less: the corners it gives back aren't selected.
    harness.get_by_label("Sphere").click();
    harness.run_steps(2);
    assert_eq!(selected(&harness), 0);

    // Splats selected in a corner; the keeping box fits them from its
    // row's menu.
    let n = select_box(&mut harness, 0.5, 0.9);
    assert!(n > 0);
    let row = harness.get_by_label_contains("Crop box 1").rect().center();
    let right_button = |pressed| egui::Event::PointerButton {
        pos: row,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    harness.event(egui::Event::PointerMoved(row));
    harness.step();
    harness.event(right_button(true));
    harness.step();
    harness.event(right_button(false));
    harness.run_steps(3);
    harness.get_by_label("Fit to selection").click();
    harness.run_steps(2);
    assert_eq!(harness.state().history.undo_name(), Some("Fit Crop Volume"));
    let (lo, hi) = gw_core::crop::fit_box(doc(&harness), 0, true).expect("a selection");
    let crop = doc(&harness).layers()[0].crop.clone().expect("a crop");
    let center = crop.volumes[0].volume.translation;
    assert!(
        center.abs_diff_eq((lo + hi) * 0.5, 1e-4),
        "{center} around {lo}..{hi}"
    );
    assert_eq!(selected(&harness), n, "the selection stays");
    assert_eq!(
        harness.state().shared.active_object,
        Some(ActiveObject::Layer(0))
    );
}

/// Box-selects over the whole view; returns how many splats are selected.
fn box_select_view(harness: &mut Harness<'_, GausswerkApp>) -> usize {
    let view = harness.state().viewport.rect;
    drag(
        harness,
        view.left_top() + egui::vec2(5.0, 5.0),
        view.right_bottom() - egui::vec2(5.0, 5.0),
    );
    settle(harness);
    selected(harness)
}

/// For the crop test, after a box keeping `kept` splats, drawn as `lit`
/// pixels: a second volume, with nothing selected, half the size of the
/// box, in its middle, cutting. As a sphere, the kept half loses about π/16
/// of itself. Removing it deletes nothing.
fn a_second_volume_cuts_a_hole(harness: &mut Harness<'_, GausswerkApp>, kept: usize, lit: usize) {
    key(harness, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
    harness.step();
    key(harness, Key::C, Modifiers::NONE);
    harness.step();
    harness.step();
    harness.get_by_label("Sphere").click();
    harness.step();
    harness.step();
    let crop = doc(harness).layers()[0].crop.clone().expect("a crop");
    assert_eq!(crop.volumes.len(), 2);
    assert!(crop.volumes[1].cut && crop.volumes[1].shape == gw_core::crop::CropShape::Sphere);
    assert_eq!(
        harness.query_all_by_label_contains("Cut sphere 2").count(),
        2
    );
    let holed = gw_core::layer::flatten(doc(harness)).len();
    let expected = kept as f32 * (1.0 - std::f32::consts::PI / 16.0);
    assert!(
        (holed as f32 - expected).abs() < 200.0,
        "export keeps {holed}, about {expected} expected"
    );
    // The GPU agrees: drawn pixels and a box selection over the view.
    let lit_holed = lit_pixels(harness);
    let ratio = lit_holed as f32 / lit as f32;
    assert!((0.7..0.9).contains(&ratio), "{lit_holed} of {lit} lit");
    let boxed = box_select_view(harness);
    assert!(
        boxed.abs_diff(holed) < 100,
        "box selected {boxed} of {holed}"
    );

    // Applied alone, the sphere deletes what it cuts and goes; the box
    // stays, and cuts what it did. (The box selection handed the active
    // object back to the layer: its row picks it again.)
    harness.get_by_label_contains("Cut sphere 2").click();
    harness.run_steps(2);
    open_layer_menu(harness);
    harness.get_by_label("Apply this volume").click();
    harness.run_steps(2);
    let d = doc(harness);
    let crop = d.layers()[0].crop.clone().expect("the box stays");
    assert_eq!(crop.volumes.len(), 1);
    assert!(!crop.volumes[0].cut && crop.volumes[0].enabled);
    assert_eq!(d.live_count(), 10_000 - (kept - holed));
    assert_eq!(gw_core::layer::flatten(d).len(), holed);
    key(harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    harness.get_by_label_contains("Cut sphere 2").click();
    harness.run_steps(2);

    open_layer_menu(harness);
    harness.get_by_label("Remove").click();
    harness.step();
    harness.step();
    let d = doc(harness);
    assert_eq!(
        d.layers()[0].crop.as_ref().map(|c| c.volumes.len()),
        Some(1)
    );
    assert_eq!(d.live_count(), 10_000);
}
