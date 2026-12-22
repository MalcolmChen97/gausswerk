//! COLMAP captures: attaching one with its cameras, and view jobs that
//! render it.

use super::*;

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
    let mut harness = or_skip!(harness());
    let dir = temp_path("capture");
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
        harness
            .state()
            .toasts
            .status
            .starts_with("8 cameras (PINHOLE)"),
        "{}",
        harness.state().toasts.status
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
    let report = harness.state().toasts.status.clone();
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

/// A depth map that doesn't read leaves the capture attached, with a
/// warning that names it; a folder that isn't a dataset attaches nothing,
/// and its path is a detail.
#[test]
fn what_doesnt_read_of_a_capture_is_said() {
    let mut harness = or_skip!(harness());
    let dir = temp_path("capture_unread");
    let _ = std::fs::remove_dir_all(&dir);
    write_grid_capture(&dir);
    std::fs::create_dir_all(dir.join("depth")).unwrap();
    std::fs::write(dir.join("depth").join("0.png"), "not a picture").unwrap();
    attach_capture(&mut harness, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(doc(&harness).layers()[0].capture.is_some());
    let [(gw_plugin_api::Notice::Warning, said)] = harness.state().toasts.messages() else {
        panic!("one warning, not {:?}", harness.state().toasts.messages());
    };
    assert!(said.text.starts_with("1 depth or normal map"), "{said}");
    assert!(said.details.as_ref().unwrap().contains("0.png"), "{said}");

    let empty = temp_path("capture_none");
    std::fs::create_dir_all(&empty).unwrap();
    attach_capture(&mut harness, &empty);
    let _ = std::fs::remove_dir_all(&empty);
    let Some((gw_plugin_api::Notice::Error, said)) = harness.state().toasts.messages().last()
    else {
        panic!("an error, not {:?}", harness.state().toasts.messages());
    };
    assert!(said.text.contains("no COLMAP model"), "{said}");
    let folder = empty.display().to_string();
    assert!(!said.text.contains(&folder), "{said}");
    assert_eq!(said.details.as_deref(), Some(folder.as_str()));
}

/// Once a layer with a capture is meshed, and hidden by its mesh, Mesh
/// from Splats still offers the capture's options for Update, which meshes that
/// layer again.
#[test]
fn the_capture_options_stay_for_update() {
    let mut harness = or_skip!(harness());
    let dir = temp_path("capture_update");
    let _ = std::fs::remove_dir_all(&dir);
    write_grid_capture(&dir);
    attach_capture(&mut harness, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    open_panel(&mut harness, "Mesh from Splats");
    // Without the views, which aren't what's tested.
    harness.get_by_label("Use the capture's views").click();
    harness.run_steps(2);
    harness.get_by_label("Convert to mesh Enter").click();
    harness.run_steps(2);
    finish_job(&mut harness);
    harness.run_steps(3);
    let status = harness.state().toasts.status.clone();
    assert!(status.starts_with("Made"), "{status}");
    assert!(!doc(&harness).layers()[0].visible, "the splats are hidden");

    // Unfolded, the options are there.
    let applied = format!("{} Mesh from Splats", icons::CHECK);
    let header = harness.get_by_label(&applied).rect();
    let close = harness.get_by_label("Close Esc").rect();
    click_with(
        &mut harness,
        PointerButton::Primary,
        egui::pos2(close.left() - 6.0, header.center().y),
        Modifiers::NONE,
    );
    harness.run_steps(3);
    harness.get_by_label("Use the capture's views").click();
    harness.run_steps(2);
    assert!(harness.query_by_label("Update Enter").is_some());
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
            let (maps, _) = self.views.finish(maps, progress.span(0.0, 0.5))?;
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
    let mut harness = or_skip!(harness_with(cloud));
    let dir = temp_path("view_job");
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
    assert_eq!(harness.state().toasts.status, "rendered");
    let solid = seen.lock().unwrap().take().expect("the work ran");
    assert_eq!(solid.len(), 8);
    // Every camera looks at the grid from 0.8 away; it fills much of the view.
    assert!(solid.iter().all(|&n| n > 100), "{solid:?}");
}

/// Writes the scene to `path` as a project and opens it from there.
fn save_and_open(harness: &mut Harness<'_, GausswerkApp>, path: &std::path::Path) {
    let scene = gw_plugin_api::Scene {
        document: harness.state().session.share().unwrap(),
        camera: None,
        view: None,
        left_out: Vec::new(),
    };
    let mut file = std::fs::File::create(path).unwrap();
    gwproj().write(&scene, &mut file).unwrap();
    drop((scene, file));
    let ctx = harness.ctx.clone();
    let app = harness.state_mut();
    app.loader.load_path(&ctx, path.to_owned(), LoadMode::Open);
    finish_files(harness);
    if harness.state().project.unsaved_prompt.is_some() {
        // Drawn once to be sized, then with its buttons on.
        harness.run_steps(2);
        harness.get_by_label("Don't save").click();
        harness.run_steps(2);
    }
}

/// A project whose capture's folder moved opens with a warning, and keeps
/// it: the panel says so, and finding the folder puts it back.
#[test]
fn a_capture_whose_folder_moved_is_kept_and_found_again() {
    let mut harness = or_skip!(harness());
    let (dir, moved) = (temp_path("capture_was"), temp_path("capture_is"));
    let project = temp_path("capture.gwproj");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&moved);
    write_grid_capture(&dir);
    attach_capture(&mut harness, &dir);
    std::fs::rename(&dir, &moved).unwrap();

    // Saved again without it, too.
    for _ in 0..2 {
        save_and_open(&mut harness, &project);
        let layer = &doc(&harness).layers()[0];
        assert!(layer.capture.is_none());
        let lost = layer.lost_capture.as_ref().expect("kept");
        assert_eq!(lost.root, dir.to_string_lossy());
        let Some((gw_plugin_api::Notice::Warning, said)) = harness.state().toasts.messages().last()
        else {
            panic!("a warning, not {:?}", harness.state().toasts.messages());
        };
        assert!(said.text.contains("the folder of"), "{said}");
    }
    let _ = std::fs::remove_file(&project);

    open_panel(&mut harness, "Capture");
    shot(&mut harness, "capture_lost");
    let found = moved.clone();
    harness.state_mut().pickers.folder = Box::new(move |_| Some(found.clone()));
    harness.get_by_label("Find folder…").click();
    harness.run_steps(2);
    finish_job(&mut harness);
    let _ = std::fs::remove_dir_all(&moved);
    let layer = &doc(&harness).layers()[0];
    let capture = layer.capture.as_ref().expect("found");
    assert_eq!(capture.root, moved.to_string_lossy());
    assert!(layer.lost_capture.is_none());
    key(&mut harness, Key::Z, Modifiers::COMMAND);
    harness.step();
    assert!(doc(&harness).layers()[0].lost_capture.is_some());

    harness.get_by_label("Detach").click();
    harness.run_steps(2);
    assert!(doc(&harness).layers()[0].lost_capture.is_none());
}
