//! Compiled plugins kept between runs.

use super::*;

/// The cache files in `dir`.
fn cached_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    files
}

#[test]
#[cfg_attr(wcmp, ignore = "no compile cache on wcmp: the browser compiles")]
fn compiled_plugins_are_cached_between_runs() {
    let Some(component) = component() else {
        return;
    };
    let dir = cache_dir("kept");
    let host = || PluginHost::new(limits()).unwrap().with_cache(&dir);
    let first = host().load(component).expect("it loads");
    assert!(!first.cached(), "compiled the first time");
    let [file] = &cached_files(&dir)[..] else {
        panic!("one cache file, not {:?}", cached_files(&dir));
    };
    let name = file.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("gw_wasm_example-") && name.ends_with(".cwasm"));
    let written = std::fs::metadata(file).unwrap().modified().unwrap();

    // A new host, as in the app's next run: the code comes from the file,
    // which is left as it was, and runs the same.
    let second = host().load(component).expect("it loads");
    assert!(second.cached(), "taken from the cache the second time");
    // The cached code still says what the plugin imports.
    assert_eq!(second.rights(), first.rights());
    assert_eq!(cached_files(&dir), std::slice::from_ref(file));
    assert_eq!(
        std::fs::metadata(file).unwrap().modified().unwrap(),
        written
    );
    let doc = document();
    let selected =
        |plugin: &WasmPlugin| match &plugin.run_menu_item("faint", &doc).unwrap().actions[..] {
            [Action::Status(status)] => status.clone(),
            actions => panic!("a status, not {actions:?}"),
        };
    assert_eq!(selected(&second), selected(&first));
    // Without a cache, it's compiled each time.
    let host = PluginHost::new(limits()).unwrap();
    assert!(!host.load(component).unwrap().cached());
}

#[test]
#[cfg_attr(wcmp, ignore = "no compile cache on wcmp: the browser compiles")]
fn a_broken_cache_file_is_compiled_again_and_replaced() {
    let Some(component) = component() else {
        return;
    };
    let dir = cache_dir("broken");
    let host = PluginHost::new(limits()).unwrap().with_cache(&dir);
    drop(host.load(component).expect("it loads"));
    let [file] = &cached_files(&dir)[..] else {
        panic!("one cache file");
    };
    let good = std::fs::read(file).unwrap();
    // A byte of the code changed, header and length left as they were: only
    // the checksum at the end can tell.
    let mut flipped = good.clone();
    flipped[(good.len() - 32) / 2] ^= 0x40;
    // Shorter than a checksum (empty, and not wasmtime's output at all), the
    // right header with the rest cut off, the checksum changed, then the
    // code changed.
    for broken in [
        Vec::new(),
        b"not compiled code".to_vec(),
        good[..good.len() / 2].to_vec(),
        [&good[..good.len() - 1], &[!good[good.len() - 1]]].concat(),
        flipped,
    ] {
        std::fs::write(file, &broken).unwrap();
        let plugin = host.load(component).expect("it still loads");
        assert!(!plugin.cached(), "compiled again");
        assert!(plugin.run_menu_item("faint", &document()).is_ok());
        assert_eq!(std::fs::read(file).unwrap(), good, "and the file replaced");
        assert!(host.load(component).unwrap().cached());
    }
}

#[test]
#[cfg_attr(wcmp, ignore = "no compile cache on wcmp: the browser compiles")]
fn a_changed_plugin_gets_a_new_cache_file_and_the_old_one_goes() {
    let Some(component) = component() else {
        return;
    };
    let dir = cache_dir("changed");
    let plugins = dir.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    let path = plugins.join("example.wasm");
    let cache = dir.join("cache");
    let host = PluginHost::new(limits()).unwrap().with_cache(&cache);
    std::fs::copy(component, &path).unwrap();
    host.load(&path).unwrap();
    // Another plugin whose name starts the same is left alone.
    let fixture = minimal();
    let other = plugins.join("example-old.wasm");
    std::fs::copy(&fixture, &other).unwrap();
    host.load(&other).unwrap();
    let before = cached_files(&cache);
    assert_eq!(before.len(), 2);

    // The plugin rebuilt (here: the minimal guest under its name).
    std::fs::copy(&fixture, &path).unwrap();
    let plugin = host.load(&path).unwrap();
    assert!(!plugin.cached(), "the new build is compiled");
    assert_eq!(plugin.panels().count(), 0, "and is the new build");
    let after = cached_files(&cache);
    assert_eq!(after.len(), 2, "{after:?}");
    let new = after
        .iter()
        .find(|f| !before.contains(f))
        .expect("a new file");
    let name = new.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("example-") && !name.starts_with("example-old-"));
    assert!(after.iter().any(|f| {
        f.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("example-old-")
    }));
    assert!(host.load(&path).unwrap().cached());

    // Removed: its code goes, the other's (whose name starts the same) stays.
    host.forget(&path);
    let left = cached_files(&cache);
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(
        left[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("example-old-")
    );
}
