//! Mesh formats: writing and reading on another thread, a mesh list's files
//! fetched from its folder, and meshes turned away.

use gw_plugin_api::gw_core::mesh::{Texture, TextureRef};

use super::*;

/// The plugin's mesh format named `name`.
fn mesh_format(registry: &Registry, name: &str) -> Arc<dyn MeshFormat> {
    let found = registry.mesh_formats().iter().find(|f| f.name() == name);
    Arc::clone(found.unwrap_or_else(|| panic!("no mesh format {name}")))
}

/// A folder of its own for a test's files, emptied.
fn files_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mesh-files-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A triangle in an ASCII STL.
const TRIANGLE_STL: &str = "solid tri
facet normal 0 0 1
outer loop
vertex 0 0 0
vertex 1 0 0
vertex 0 1 0
endloop
endfacet
endsolid tri
";

/// A mesh of one triangle.
fn triangle_of(material: Material) -> Arc<Mesh> {
    let corners = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let triangle = Primitive::new(corners, None, vec![0, 1, 2], Arc::new(material));
    Arc::new(Mesh::new("tri", vec![triangle]))
}

/// The textures of a scene being written are there to read: the plugin's
/// STL names a part whose material has no name after its texture.
#[test]
fn a_mesh_format_reads_the_textures_of_what_it_writes() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let bricks = Texture::new("old bricks", 1, 1, vec![255; 4]);
    let material = Material {
        base_color_texture: Some(TextureRef::new(Arc::new(bricks))),
        ..Material::default()
    };
    let mut scene = MeshScene::default();
    let mut node = MeshNode::new("n", None, Mat4::IDENTITY);
    node.mesh = Some(triangle_of(material));
    scene.nodes.push(node);
    let mut data = Vec::new();
    let stl = mesh_format(&registry, "STL (ASCII)");
    stl.write(&scene, &mut data).unwrap();
    assert!(data.starts_with(b"solid old_bricks\n"));
}

#[test]
fn a_plugins_mesh_format_writes_and_reads_files_on_another_thread() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let info = registry.plugins().next().unwrap();
    assert!(info.formats.contains(&"STL (ASCII)"));
    let stl = mesh_format(&registry, "STL (ASCII)");
    // STL says nothing of which way is up: written in the scene's axes.
    assert!(stl.can_read() && stl.can_write() && !stl.writes_y_up());

    // A triangle shown by two nodes, the second one moved, under the first.
    let material = Material {
        name: "red part".into(),
        ..Material::default()
    };
    let triangle = triangle_of(material);
    let mut scene = MeshScene::default();
    for (parent, x) in [(None, 0.0), (Some(0), 5.0)] {
        let mut node = MeshNode::new("n", parent, Mat4::from_translation(Vec3::X * x));
        node.mesh = Some(Arc::clone(&triangle));
        scene.nodes.push(node);
    }
    // On a thread of its own, as the app's saver and loader do.
    let (text, read) = elsewhere(move || {
        let mut data = Vec::new();
        stl.write(&scene, &mut data)?;
        let read = stl.read(&data, &|_| None)?.scene;
        Ok::<_, String>((String::from_utf8(data).unwrap(), read))
    })
    .expect("written and read");
    // A solid per node's primitive, named after its material.
    assert!(
        text.starts_with("solid red_part\nfacet normal 0 0 1\n"),
        "{text}"
    );
    assert_eq!(text.matches("endsolid red_part\n").count(), 2, "{text}");
    assert!(text.contains("vertex 6 0 0"), "the second node's: {text}");
    assert_eq!(read.stats().triangles, 2);
    // An STL has no nodes: one at the top for its one mesh.
    assert_eq!(read.nodes.len(), 1);
    let positions = &read.nodes[0].mesh.as_ref().unwrap().primitives[0].positions;
    assert_eq!(positions[4], [6.0, 0.0, 0.0]);

    let binary = [b"solid".as_slice(), &[0xff; 80]].concat();
    let error = mesh_format(&registry, "STL (ASCII)")
        .read(&binary, &|_| None)
        .unwrap_err();
    assert!(error.contains("binary STL"), "{error}");
}

#[test]
fn a_mesh_list_fetches_the_files_it_names_from_its_folder() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let dir = files_dir("list");
    std::fs::create_dir_all(dir.join("parts")).unwrap();
    std::fs::write(dir.join("parts/tri.stl"), TRIANGLE_STL).unwrap();
    // 2 by 1 pixels: red, blue.
    std::fs::write(dir.join("look.ppm"), "P3 2 1 255\n255 0 0 0 0 255\n").unwrap();
    let list = "gwlist
color 255 128 0
stl parts/tri.stl
stl parts\\tri.stl 2 0 0  # Windows' separator
texture look.ppm
stl ./parts/tri.stl 0 0 3
";
    let path = dir.join("scene.gwlist");
    std::fs::write(&path, list).unwrap();
    // Found by its first bytes, whatever its name.
    let formats = registry.file_formats();
    let Some(FileFormat::Mesh(format)) =
        formats.reader_for("scene.txt", &Arc::new(list.as_bytes().to_vec()))
    else {
        panic!("not read as a mesh");
    };
    let scene = format
        .read_from(Some(&path), Arc::new(list.as_bytes().to_vec()), &|_| None)
        .expect("read")
        .scene;
    assert_eq!(scene.nodes.len(), 3);
    let meshes: Vec<_> = scene
        .nodes
        .iter()
        .map(|n| n.mesh.clone().unwrap())
        .collect();
    // Keyed by the path as written: `parts\tri.stl` is another mesh.
    assert!(!Arc::ptr_eq(&meshes[0], &meshes[2]));
    assert_eq!(scene.nodes[1].local, Mat4::from_translation(Vec3::X * 2.0));
    let colored = &meshes[0].primitives[0];
    let [r, g, b, a] = colored.material.base_color;
    assert_eq!((r, b, a), (1.0, 0.0, 1.0));
    assert!((g - 0.2158).abs() < 1e-3, "sRGB 128 as linear: {g}");
    assert!(colored.material.base_color_texture.is_none() && colored.uvs[0].is_none());
    let textured = &meshes[2].primitives[0];
    let texture = &textured
        .material
        .base_color_texture
        .as_ref()
        .unwrap()
        .texture;
    assert_eq!((texture.width, texture.height), (2, 1));
    assert_eq!(texture.pixels, [255, 0, 0, 255, 0, 0, 255, 255]);
    assert_eq!(textured.uvs[0].as_ref().unwrap().len(), 3);

    // Listed twice: one mesh, two nodes.
    let twice = "gwlist\nstl parts/tri.stl\nstl parts/tri.stl 1 0 0\n";
    let scene = format
        .read_from(Some(&path), Arc::new(twice.as_bytes().to_vec()), &|_| None)
        .unwrap()
        .scene;
    let [a, b] = [0, 1].map(|n| scene.nodes[n].mesh.clone().unwrap());
    assert!(Arc::ptr_eq(&a, &b));

    // Without the file's folder there's nothing to fetch.
    let error = format.read(list.as_bytes(), &|_| None).unwrap_err();
    assert!(error.contains("isn't in a folder"), "{error}");
    let missing = "gwlist\nstl parts/gone.stl\n";
    let error = format
        .read_from(Some(&path), Arc::new(missing.as_bytes().to_vec()), &|_| {
            None
        })
        .unwrap_err();
    assert_eq!(error, "line 2: parts/gone.stl: not found");

    // Its meshes can go without a texture.
    let plain = "gwlist\ntexture gone.ppm\nstl parts/tri.stl\nstl parts/tri.stl 1 0 0\n";
    let file = format
        .read_from(Some(&path), Arc::new(plain.as_bytes().to_vec()), &|_| None)
        .unwrap();
    assert_eq!(file.scene.nodes.len(), 2);
    assert_eq!(file.left_out, ["texture gone.ppm not found"]);
}

#[test]
fn the_resolver_keeps_to_the_files_folder() {
    let limits = Limits {
        host_memory: 1 << 20,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let format = mesh_format(&registry, "Misbehaving mesh");
    let root = files_dir("resolver");
    let dir = root.join("model");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(root.join("secret.txt"), "secret").unwrap();
    std::fs::write(dir.join("sub/near.txt"), "near").unwrap();
    std::fs::write(dir.join("big.bin"), vec![0u8; 2 << 20]).unwrap();
    let path = dir.join("model.misbehave-mesh");
    // What the resolver said, as the plugin reports it.
    let say = |what: &str| {
        let data = format!("misbehave-mesh:{what}");
        format
            .read_from(Some(&path), Arc::new(data.as_bytes().to_vec()), &|_| None)
            .unwrap_err()
    };
    assert_eq!(say("resolve sub/near.txt"), "read 4 bytes");
    assert_eq!(say("resolve sub\\near.txt"), "read 4 bytes");
    let secret = root.join("secret.txt").display().to_string();
    let absolute = if cfg!(windows) { "drive" } else { "absolute" };
    for (path, why) in [
        ("../secret.txt", "`..`"),
        ("sub/../../secret.txt", "`..`"),
        ("/etc/passwd", "absolute"),
        ("\\\\server\\share\\a.txt", "absolute"),
        (secret.as_str(), absolute),
        ("sub/gone.txt", "not found"),
        ("sub", "not a file"),
        ("big.bin", "larger than the 1 MB"),
    ] {
        let said = say(&format!("resolve {path}"));
        assert!(said.contains(why), "{path}: {said}");
    }
    // What only Windows gives a meaning: elsewhere they're names like others.
    if cfg!(windows) {
        for (path, why) in [
            ("C:/Windows/win.ini", "drive"),
            ("sub/near.txt:stream", "stream"),
            ("nul", "device"),
            ("sub/con.txt", "device"),
        ] {
            let said = say(&format!("resolve {path}"));
            assert!(said.contains(why), "{path}: {said}");
        }
    }
    let many = say("many sub/near.txt");
    assert!(
        many.starts_with(&format!("after {MAX_FILES}: ")) && many.contains("more than"),
        "{many}"
    );

    // A link inside the folder that leads out of it. Making one may need
    // rights the test doesn't have (Windows without developer mode).
    let link = dir.join("link.txt");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(root.join("secret.txt"), &link);
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(root.join("secret.txt"), &link);
    match made {
        Ok(()) => {
            let said = say("resolve link.txt");
            assert!(said.contains("leads out of the folder"), "{said}");
        }
        Err(e) => eprintln!("no link made ({e}): not checked"),
    }
    // A directory junction needs no such rights: a folder inside that is
    // another one outside.
    #[cfg(windows)]
    {
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(root.join("outside/far.txt"), "far").unwrap();
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.join("junction"))
            .arg(root.join("outside"))
            .output()
            .is_ok_and(|out| out.status.success());
        if made {
            let said = say("resolve junction/far.txt");
            assert!(said.contains("leads out of the folder"), "{said}");
        } else {
            eprintln!("no junction made: not checked");
        }
    }
}

#[test]
fn meshes_that_dont_add_up_are_turned_away_with_a_reason() {
    let limits = Limits {
        host_memory: 64 << 20,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let format = mesh_format(&registry, "Misbehaving mesh");
    let read = |how: &str| {
        let data = format!("misbehave-mesh:{how}");
        format.read(data.as_bytes(), &|_| None).unwrap_err()
    };
    assert_eq!(read("indices"), "vertex 3 of a primitive with 3");
    assert!(read("lists").contains("don't agree"));
    assert!(read("nan").contains("isn't a number"));
    assert_eq!(
        read("texture"),
        "texture bad: 3 bytes for 2×2 pixels (16 expected)"
    );
    assert!(read("node").contains("no node 5 before it"));
    let grow = read("grow");
    assert!(grow.contains("64 MB"), "{grow}");

    // Only those files' instances stopped: the plugin carries on.
    let actions = run_in_app(&mut registry, "Select Faint Splats", &document());
    assert!(actions.is_some());
}
