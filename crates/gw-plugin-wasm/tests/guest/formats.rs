//! Splat formats: writing and reading files on another thread, and failing
//! one file only.

use super::*;

#[test]
fn a_plugins_format_writes_and_reads_files_on_another_thread() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let info = registry.plugins().next().unwrap();
    assert!(info.formats.contains(&"Point list (.xyz)"));
    // On a thread of its own, as the app's loader does, while the plugin's
    // instance stays on this one: each call starts a fresh instance there.
    let formats: Vec<Arc<dyn SplatFormat>> = registry.formats().to_vec();
    let (data, read) = elsewhere(move || {
        let xyz = formats.iter().find(|f| f.name() == "Point list (.xyz)");
        let mut data = Vec::new();
        // With the viewport's anti-aliasing filter on, which it says.
        xyz.unwrap().write(document().splats(), true, &mut data)?;
        let data = Arc::new(data);
        let format = format_for(&formats, "points.xyz", &data).expect("found");
        format.read(&data, &|_| None).map(|read| (data, read))
    })
    .expect("written and read");
    let head = b"# x y z r g b\n# antialiased\n0 0 0 128 128 128\n1 0 0 255 255 255\n";
    assert!(data.starts_with(head));

    // Past the plugin's chunks of 65536 splats, positions exactly as they
    // were, base colors to the nearest of 256 levels.
    let doc = document();
    let cloud = doc.splats();
    assert_eq!(read.cloud.positions, cloud.positions);
    assert!(read.antialiased);
    let base = |dc: f32| (0.5 + 0.282_094_8 * dc).clamp(0.0, 1.0);
    for (a, b) in read.cloud.sh_dc.iter().zip(&cloud.sh_dc) {
        assert!((base(a[0]) - base(b[0])).abs() < 0.6 / 255.0, "{a:?} {b:?}");
    }
    assert!(read.cloud.opacities.iter().all(|&o| o == 3.0));
}

/// A splat file's neighbours, fetched from its folder as a mesh file's are.
#[test]
fn a_splat_format_fetches_files_from_its_folder() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("splat-files");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("more.xyz"), "4 5 6\n# include more.xyz\n").unwrap();
    std::fs::write(dir.join("broken.xyz"), "4 5\n").unwrap();
    let path = dir.join("points.xyz");
    let formats = registry.formats().to_vec();
    let format = format_for(&formats, "points.xyz", &Arc::default()).expect("found by extension");
    let read = |path: Option<&Path>, list: &str| {
        format.read_from(path, Arc::new(list.as_bytes().to_vec()), &|_| None)
    };
    let file = read(Some(&path), "1 2 3\n# include more.xyz\n7 8 9\n").expect("read");
    let mut positions = file.cloud.positions.to_vec();
    positions.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert_eq!(
        positions,
        [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]]
    );

    let error = |path, list| read(path, list).err().expect("an error");
    assert_eq!(
        error(Some(&path), "# include gone.xyz\n"),
        "line 1: gone.xyz: not found"
    );
    assert_eq!(
        error(Some(&path), "# include broken.xyz\n"),
        "broken.xyz: line 1: 2 numbers, not 3 or 6"
    );
    let nowhere = error(None, "# include more.xyz\n");
    assert!(nowhere.contains("isn't in a folder"), "{nowhere}");

    // It's told the file's name without its folder, if it has one.
    let asks = Arc::new(b"misbehave:name".to_vec());
    let format = format_for(&formats, "a.misbehave", &asks).expect("a format");
    for (path, said) in [(Some(&path), "I'm \"points.xyz\""), (None, "I'm \"\"")] {
        let read = format.read_from(path.map(|p| &**p), Arc::clone(&asks), &|_| None);
        assert_eq!(read.err().as_deref(), Some(said));
    }
}

/// What a file can't hold, it says: the coefficients of the cloud written.
#[test]
fn a_splat_format_knows_the_view_dependent_color_it_leaves_out() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    doc.set_sh_rest_count(9);
    let mut formats = registry.formats().iter();
    let xyz = formats.find(|f| f.name() == "Point list (.xyz)").unwrap();
    let mut data = Vec::new();
    xyz.write(doc.splats(), false, &mut data).unwrap();
    let head = b"# x y z r g b\n# 9 view-dependent coefficients a splat left out\n0 0 0 ";
    assert!(data.starts_with(head));
}

/// Which of the plugin's formats reads a file, as the app finds it.
#[test]
fn a_plugins_formats_say_which_files_are_theirs_by_content() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let formats = registry.file_formats();
    let reader = |name: &str, data: &[u8]| {
        let found = formats.reader_for(name, &Arc::new(data.to_vec()));
        found.map(|reader| match reader {
            FileFormat::Splats(format) => format.name().to_owned(),
            FileFormat::Mesh(format) => format.name().to_owned(),
            FileFormat::Project(format) => format.name().to_owned(),
        })
    };
    let (points, stl) = (Some("Point list (.xyz)"), Some("STL (ASCII)"));
    let check = |name: &str, data: &[u8], format: Option<&str>| {
        assert_eq!(reader(name, data).as_deref(), format, "{name}: {data:?}");
    };
    check("a.txt", b"# scanned\n\n1 2 3\n", points);
    check("a.txt", b"some words\n", None);
    check("a.txt", b"", None);
    check("a.txt", b"solid part\n facet normal 0 0 1\n", stl);
    // A binary STL may start as an ASCII one does: only its name says STL.
    let binary = [b"solid".as_slice(), &[0; 80]].concat();
    check("a.txt", &binary, None);
    check("a.stl", &binary, stl);
    // Stopped while asked: it doesn't recognize the file, and the others are
    // asked still.
    check("a.txt", b"misbehave:sniff", None);
    check("a.xyz", b"misbehave:sniff", points);
    check("a.txt", b"misbehave:lists", Some("Misbehaving"));
    // Asked without the app's sharing the file, too.
    let xyz = &registry.formats()[0];
    assert!(xyz.sniff(b"1 2 3\n") && !xyz.sniff(b"solid"));
}

#[test]
fn a_format_that_fails_or_misbehaves_stops_only_that_file() {
    let limits = Limits {
        // Short on wasmtime, which stops the endless loop below at it. On
        // wcmp nothing stops a call, and one over its limit fails once it
        // returns, in place of its own error: the calls here are to fail
        // for their own reasons, however slow the machine.
        file_time: if cfg!(wcmp) {
            Duration::from_secs(10)
        } else {
            Duration::from_millis(300)
        },
        host_memory: 64 << 20,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let formats = registry.formats().to_vec();
    let read = |name: &str, data: &[u8]| {
        let data = &Arc::new(data.to_vec());
        let format = format_for(&formats, name, data).expect("a format");
        format.read(data, &|_| None).err().expect("an error")
    };
    assert_eq!(
        read("a.xyz", b"1 2 3\n4 5\n"),
        "line 2: 2 numbers, not 3 or 6"
    );
    // Found by its first bytes, whatever its name.
    let lists = read("a.txt", b"misbehave:lists");
    assert!(lists.contains("don't agree"), "{lists}");
    let grow = read("a.txt", b"misbehave:grow");
    assert!(grow.contains("64 MB"), "{grow}");
    // On wcmp nothing stops a call while it runs.
    #[cfg(not(wcmp))]
    {
        // Stopped at its limit, or the read would never return.
        let endless = read("a.txt", b"misbehave:loop");
        assert!(
            endless.contains("stopped") && endless.contains("interrupt"),
            "{endless}"
        );
    }

    // Only that file's instance stopped: the plugin carries on.
    let actions = run_in_app(&mut registry, "Select Faint Splats", &document());
    assert!(actions.is_some_and(|a| a.iter().any(|a| matches!(a, ToolAction::Edit(_)))));
}

/// On wcmp a format's call over its time limit can't be stopped, but it
/// fails once it returns, and ends only the plugin's side instance, which is
/// made again: the next file and the plugin's menus carry on.
#[test]
#[cfg(wcmp)]
fn a_format_over_its_time_limit_fails_once_it_returns_on_wcmp() {
    let Some(plugin) = load(Limits {
        file_time: Duration::ZERO,
        ..limits()
    }) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let formats = registry.formats().to_vec();
    let points = Arc::new(b"1 2 3\n".to_vec());
    let xyz = format_for(&formats, "a.xyz", &points).expect("a format");
    for _ in 0..2 {
        let why = xyz
            .read(
                b"1 2 3
",
                &|_| None,
            )
            .err()
            .expect("over its limit");
        assert!(
            why.contains("the plugin stopped: it ran for")
                && why.ends_with("over its time limit of 0 ms"),
            "{why}"
        );
    }
    let actions = run_in_app(&mut registry, "Select Faint Splats", &document());
    assert!(actions.is_some_and(|a| a.iter().any(|a| matches!(a, ToolAction::Edit(_)))));
}
