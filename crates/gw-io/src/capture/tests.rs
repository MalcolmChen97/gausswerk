use glam::{DQuat, DVec2, DVec3, Vec3};
use gw_core::capture::anchor::{Distance, PriorSpace};
use gw_core::capture::depth::ViewMap;
use gw_core::capture::{
    DepthReading, Distortion, Lens, LensModel, NormalConvention, Pose, SparsePoints, View,
};

use super::*;

/// A dataset as LichtFeld writes one for a distorted lens: a slanted
/// wall (`n · p = 8`) seen by OPENCV cameras, depth priors holding the
/// ray distance min–max normalized per image, normals in OpenCV camera
/// space, no anchors file.
pub(crate) fn write_dataset(dir: &Path) {
    let n = DVec3::new(0.2, -0.1, 1.0).normalize();
    let lens = Lens::new(
        LensModel::OpenCv,
        160,
        120,
        DVec2::new(150.0, 151.0),
        DVec2::new(81.0, 59.0),
        Distortion {
            radial: [-0.15, 0.04, 0.0],
            tangential: [0.002, -0.001],
            ..Default::default()
        },
    );
    let mut views = Vec::new();
    for k in 0..12 {
        let f = |s: f64| ((k as f64 * s).fract() - 0.5) * 2.0;
        views.push(View {
            name: format!("img_{k:02}.jpg"),
            lens: 0,
            pose: Pose {
                rotation: DQuat::from_rotation_y(0.25 * f(0.618))
                    * DQuat::from_rotation_x(0.2 * f(0.414))
                    * DQuat::from_rotation_z(0.3 * f(0.271)),
                translation: DVec3::new(f(0.732), f(0.123), 0.5 * f(0.9)),
            },
            observed: Vec::new(),
            depth: None,
            normal: None,
            anchor: None,
        });
    }
    // Points on the wall, observed where they're imaged.
    let mut points = SparsePoints::default();
    for i in 0..3000 {
        let f = |s: f64| ((i as f64 * s).fract() - 0.5) * 2.0;
        let (a, b) = (f(0.618) * 6.0, f(0.414) * 5.0);
        let t1 = n.cross(DVec3::Y).normalize();
        let t2 = n.cross(t1);
        let p = n * 8.0 + t1 * a + t2 * b;
        let index = points.len() as u32;
        for v in &mut views {
            if let Some(px) = lens.project(v.pose.to_camera(p))
                && lens.contains(px)
            {
                v.observed.push(index);
            }
        }
        points.positions.push(p.as_vec3());
        points.colors.push([128; 3]);
        points.errors.push(0.5);
        points.tracks.push(4);
    }
    let model = colmap::Model {
        lenses: vec![lens.clone()],
        views: views.clone(),
        points,
    };
    let files = colmap::write_model_txt(&model);
    let sparse = dir.join("sparse").join("0");
    std::fs::create_dir_all(&sparse).unwrap();
    std::fs::write(sparse.join("cameras.txt"), files.cameras).unwrap();
    std::fs::write(sparse.join("images.txt"), files.images).unwrap();
    std::fs::write(sparse.join("points3D.txt"), files.points).unwrap();
    for sub in ["images", "depth", "normals"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }

    for v in &views {
        // Wall in camera space: n_c · p = d_c.
        let n_c = v.pose.rotation * n;
        let d_c = 8.0 + n_c.dot(v.pose.translation);
        let mut dist = vec![0.0; 160 * 120];
        for y in 0..120 {
            for x in 0..160 {
                let ray = lens
                    .ray(DVec2::new(x as f64 + 0.5, y as f64 + 0.5))
                    .unwrap();
                dist[y * 160 + x] = d_c / n_c.dot(ray);
            }
        }
        let (lo, hi) = dist
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), &d| (l.min(d), h.max(d)));
        let depth = image::ImageBuffer::<image::Luma<u16>, _>::from_fn(160, 120, |x, y| {
            let d = dist[(y * 160 + x) as usize];
            image::Luma([((0.02 + 0.98 * (d - lo) / (hi - lo)) * 65535.0).round() as u16])
        });
        let stem = v.name.trim_end_matches(".jpg");
        depth
            .save(dir.join("depth").join(format!("{stem}.png")))
            .unwrap();
        // Facing the camera: the wall's normal points away from it.
        let facing = -n_c;
        let normal = image::ImageBuffer::<image::Rgb<u16>, _>::from_pixel(
            160,
            120,
            image::Rgb(
                facing
                    .to_array()
                    .map(|c| ((c * 0.5 + 0.5) * 65535.0).round() as u16),
            ),
        );
        normal
            .save(dir.join("normals").join(format!("{stem}.png")))
            .unwrap();
    }
}

#[test]
fn distorted_lens_priors_read_as_ray_distances() {
    let dir = std::env::temp_dir().join(format!("gw_capture_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_dataset(&dir);
    let progress = gw_core::progress::Progress::default();
    let capture = read_capture(&dir, progress.span(0.0, 1.0)).unwrap().0;
    // The priors at a smaller map's pixels, as camera z: on the wall.
    let n = DVec3::new(0.2, -0.1, 1.0).normalize();
    for view in capture.views.iter().take(3) {
        let lens = capture.lens(view).scaled(80, 60);
        let z = prior_depth(&capture, view, &lens).unwrap().unwrap();
        let n_c = view.pose.rotation * n;
        let d_c = 8.0 + n_c.dot(view.pose.translation);
        let mut checked = 0;
        for y in 0..60 {
            for x in 0..80 {
                let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                let ray = lens.ray(p).unwrap();
                let want = (d_c / n_c.dot(ray) * ray.z) as f32;
                let got = z[y * 80 + x];
                if got.is_finite() {
                    checked += 1;
                    assert!(
                        (got - want).abs() < 0.01 * want,
                        "{x}, {y}: {got} vs {want}"
                    );
                }
            }
        }
        assert!(checked > 4000, "{checked}");
        // The normal priors: the wall's normal, in camera space.
        let normals = prior_normals(&capture, view, &lens).unwrap().unwrap();
        let known: Vec<&Vec3> = normals.iter().filter(|v| **v != Vec3::ZERO).collect();
        assert!(known.len() > 4000, "{}", known.len());
        for v in known {
            assert!(v.as_dvec3().dot(n_c).abs() > 0.999, "{v}");
        }
    }
    // Maps whose splats show the wall take the normals.
    let mut maps: Vec<Option<ViewMap>> = capture
        .views
        .iter()
        .map(|view| {
            let lens = capture.lens(view).scaled(80, 60);
            let z = prior_depth(&capture, view, &lens).unwrap().unwrap();
            Some(ViewMap::from_depth(view.pose, lens, z))
        })
        .collect();
    let kinds = PriorKinds {
        depth: false,
        normals: true,
    };
    let dropped = add_priors(&capture, &mut maps, kinds, progress.span(0.0, 1.0)).unwrap();
    assert_eq!(dropped, PriorsDropped::default());
    assert!(maps.iter().flatten().all(|m| !m.normals.is_empty()));
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(capture.views.len(), 12);
    assert_eq!(capture.lenses[0].model, LensModel::OpenCv);
    assert_eq!(capture.views_with_depth(), 12);
    let (reading, error) = capture.priors.depth.unwrap();
    assert_eq!(reading, DepthReading::new(PriorSpace::Depth, Distance::Ray));
    assert!(error < 0.005, "{error}");
    assert!(!capture.priors.anchors_from_file);
    assert_eq!(capture.anchored_views(), 12);
    let normals = capture.priors.normals.unwrap();
    assert_eq!(
        normals.convention,
        NormalConvention::OPENCV_CAMERA,
        "{normals:?}"
    );
    assert!(normals.by_reference && normals.score > 0.99, "{normals:?}");
}

/// Priors that don't read are named, once each, and their views do
/// without: those looked at when the capture is read, and the rest when
/// they're added to maps.
#[test]
fn priors_that_dont_read_are_named() {
    let dir = std::env::temp_dir().join(format!("gw_capture_unread_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_dataset(&dir);
    std::fs::write(dir.join("depth/img_03.png"), "not a picture").unwrap();
    let progress = gw_core::progress::Progress::default();
    let (capture, unread) = read_capture(&dir, progress.span(0.0, 1.0)).unwrap();
    assert_eq!(
        unread.headline(),
        "1 depth or normal map didn't read: its view goes without."
    );
    assert!(unread.details().contains("img_03.png: "), "{unread:?}");
    assert_eq!(unread.details().lines().count(), 1);
    assert_eq!(capture.anchored_views(), 11);

    // Broken since.
    std::fs::write(dir.join("normals/img_05.png"), "not a picture").unwrap();
    std::fs::remove_file(dir.join("depth/img_07.png")).unwrap();
    let mut maps: Vec<Option<ViewMap>> = capture
        .views
        .iter()
        .map(|view| {
            let lens = capture.lens(view).scaled(16, 12);
            let depth = vec![f32::NAN; 16 * 12];
            Some(ViewMap::from_depth(view.pose, lens, depth))
        })
        .collect();
    let kinds = PriorKinds {
        depth: true,
        normals: true,
    };
    let dropped = add_priors(&capture, &mut maps, kinds, progress.span(0.0, 1.0)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(dropped.unread.len(), 2, "{dropped:?}");
    let details = dropped.unread.details();
    assert!(details.contains("img_05.png") && details.contains("img_07.png"));
}

#[test]
fn moved_exports_read_back_moved() {
    let base = std::env::temp_dir().join(format!("gw_capture_export_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir, out) = (base.join("dataset"), base.join("moved"));
    write_dataset(&dir);
    std::fs::write(dir.join("depth").join(ANCHORS_FILE), "{}").unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let sim = gw_core::capture::Similarity {
        scale: 3.0,
        rotation: DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2),
        translation: DVec3::new(0.0, 0.0, 5.0),
    };
    let progress = gw_core::progress::Progress::default();
    // Not into the dataset itself.
    let inside = dir.join("moved");
    std::fs::create_dir_all(&inside).unwrap();
    assert!(export_moved(&dir, &inside, &sim, progress.span(0.0, 1.0)).is_err());
    std::fs::remove_dir(&inside).unwrap();

    let exported = export_moved(&dir, &out, &sim, progress.span(0.0, 1.0)).unwrap();
    // 12 photos' depth and normal priors (the empty images folder has none).
    assert_eq!(exported.linked + exported.copied, 24);
    assert!(!out.join("depth").join(ANCHORS_FILE).exists());
    // Not again: the folder isn't empty now.
    assert!(export_moved(&dir, &out, &sim, progress.span(0.0, 1.0)).is_err());

    let before = read_capture(&dir, progress.span(0.0, 1.0)).unwrap().0;
    let after = read_capture(&out, progress.span(0.0, 1.0)).unwrap().0;
    assert_eq!(after.views.len(), before.views.len());
    assert_eq!(after.anchored_views(), 12);
    assert_eq!(after.priors.normals, before.priors.normals);
    for (a, b) in after.views.iter().zip(&before.views) {
        assert!((a.pose.center() - sim.point(b.pose.center())).length() < 1e-9);
        // Depth scales with the world.
        let (a, b) = (a.anchor.unwrap(), b.anchor.unwrap());
        assert!((a.depth(0.5).unwrap() / b.depth(0.5).unwrap() - 3.0).abs() < 0.01);
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// `GAUSSWERK_TEST_CAPTURE=<dataset folder> cargo test --release -p gw-io
/// -- --ignored --nocapture real_capture` reads a real dataset and prints
/// what it found.
#[test]
#[ignore]
fn real_capture() {
    let Ok(dir) = std::env::var("GAUSSWERK_TEST_CAPTURE") else {
        eprintln!("GAUSSWERK_TEST_CAPTURE not set");
        return;
    };
    let progress = gw_core::progress::Progress::default();
    let start = std::time::Instant::now();
    let capture = read_capture(Path::new(&dir), progress.span(0.0, 1.0))
        .unwrap()
        .0;
    eprintln!(
        "{} views, {} lenses ({}), {} points, {} with depth, {} with normals, {} anchored in {:.2?}",
        capture.views.len(),
        capture.lenses.len(),
        capture.lenses[0].model.name(),
        capture.points.len(),
        capture.views_with_depth(),
        capture.views_with_normals(),
        capture.anchored_views(),
        start.elapsed()
    );
    eprintln!("priors: {:?}", capture.priors);
    let v = &capture.views[0];
    eprintln!("{}: {:?}, {} observed", v.name, v.anchor, v.observed.len());
}

/// `GAUSSWERK_TEST_CAPTURE=<dataset folder> GAUSSWERK_TEST_EXPORT=<empty
/// folder> cargo test --release -p gw-io -- --ignored --nocapture
/// real_export` exports a real dataset scaled ×2, turned and shifted, and
/// checks it reads back moved.
#[test]
#[ignore]
fn real_export() {
    let (Ok(dir), Ok(out)) = (
        std::env::var("GAUSSWERK_TEST_CAPTURE"),
        std::env::var("GAUSSWERK_TEST_EXPORT"),
    ) else {
        eprintln!("GAUSSWERK_TEST_CAPTURE or GAUSSWERK_TEST_EXPORT not set");
        return;
    };
    let sim = gw_core::capture::Similarity {
        scale: 2.0,
        rotation: DQuat::from_rotation_z(0.3),
        translation: DVec3::new(1.0, 2.0, 3.0),
    };
    let progress = gw_core::progress::Progress::default();
    let start = std::time::Instant::now();
    let exported = export_moved(
        Path::new(&dir),
        Path::new(&out),
        &sim,
        progress.span(0.0, 1.0),
    )
    .unwrap();
    eprintln!("{exported:?} in {:.2?}", start.elapsed());
    let before = read_capture(Path::new(&dir), progress.span(0.0, 1.0))
        .unwrap()
        .0;
    let after = read_capture(Path::new(&out), progress.span(0.0, 1.0))
        .unwrap()
        .0;
    assert_eq!(after.views.len(), before.views.len());
    assert_eq!(after.views_with_depth(), before.views_with_depth());
    assert_eq!(after.views_with_normals(), before.views_with_normals());
    let worst = after
        .views
        .iter()
        .zip(&before.views)
        .map(|(a, b)| (a.pose.center() - sim.point(b.pose.center())).length())
        .fold(0.0, f64::max);
    eprintln!(
        "worst camera offset {worst:e}; depth {:?} vs {:?}; normals {:?}",
        after.priors.depth, before.priors.depth, after.priors.normals
    );
    assert!(worst < 1e-6);
}

#[test]
fn an_image_on_another_computer_has_no_prior() {
    let dir = std::env::temp_dir().join(format!("gw_capture_network_{}", std::process::id()));
    let depth = dir.join("depth");
    std::fs::create_dir_all(&depth).unwrap();
    std::fs::write(depth.join("a.png"), b"").unwrap();
    let found = |image: &str| prior_file(&dir, &depth, image);
    let network = crate::named::tests::as_network_path(&depth.join("a.jpg"));
    assert_eq!(found("a.jpg").as_deref(), Some("depth/a.png"));
    assert_eq!(found(&network), None);
    std::fs::remove_dir_all(&dir).unwrap();
}
