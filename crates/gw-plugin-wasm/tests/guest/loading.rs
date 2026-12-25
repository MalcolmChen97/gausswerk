//! What is read from a plugin before it starts: its manifest, rights and
//! contract version, and the parts it has.

use gw_plugin_api::gw_core::{Edit, Splats};

use super::*;

/// What a plugin says about itself (its `gausswerk:manifest` section) is
/// read before it runs, as its rights are. One without a manifest, or
/// whose manifest isn't right, isn't loaded, with why.
#[test]
fn a_plugins_manifest_is_read_before_it_starts() {
    let Some(component) = component() else {
        return;
    };
    let host = PluginHost::new(limits()).unwrap();
    let prepared = host.prepare(component).expect("it's prepared");
    let manifest = prepared.manifest();
    assert_eq!(manifest.id, "gausswerk.example");
    assert_eq!(manifest.version, "0.1.0");
    assert_eq!(manifest.name, "WebAssembly Example");
    let reasons: BTreeSet<_> = manifest.reasons.keys().copied().collect();
    assert_eq!(
        reasons,
        BTreeSet::from([Right::Edit, Right::Jobs, Right::Files, Right::Dialogs])
    );
    let plugin = prepared.start().expect("it starts");
    assert_eq!(plugin.manifest().id, "gausswerk.example");

    // The same component with an id that isn't one in its section (as
    // long, so the rest of the file stays as it was).
    let bytes = std::fs::read(component).unwrap();
    let find = |what: &[u8], from: usize| {
        let found = bytes[from..].windows(what.len()).position(|w| w == what);
        from + found.expect("in the file")
    };
    let (good, bad) = (b"\"gausswerk.example\"", b"\"Gausswerk.example\"");
    let at = find(good, find(b"gausswerk:manifest", 0));
    let mut broken = bytes.clone();
    broken[at..at + bad.len()].copy_from_slice(bad);
    let dir = cache_dir("broken-manifest");
    std::fs::write(dir.join("broken.wasm"), broken).unwrap();
    let Err(e) = host.prepare(&dir.join("broken.wasm")) else {
        panic!("loaded with a broken manifest");
    };
    let why = format!("{e:#}");
    assert!(
        why.contains("its manifest (`gausswerk:manifest`) isn't right"),
        "{why}"
    );
    assert!(why.contains("isn't `author.plugin`"), "{why}");

    // With the section by another name, it has none.
    let mut without = bytes.clone();
    let at = find(b"gausswerk:manifest", 0);
    without[at..at + 9].copy_from_slice(b"something");
    let Err(e) = host.prepare_bytes(&dir.join("without.wasm"), &without) else {
        panic!("loaded without a manifest");
    };
    let why = format!("{e:#}");
    assert!(why.contains("it has no manifest"), "{why}");
}

#[test]
fn a_menu_item_can_be_on_the_tools_rail_too() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let items = registry.menu_items_mut();
    let rail = |label: &str| {
        let item = items.iter().find(|m| m.about().name == label).expect(label);
        (item.about().role, item.about().icon.to_owned())
    };
    // From `menu-item-roles`.
    assert_eq!(
        rail("Delete Faint Splats"),
        (Some(Role::CleanUp), icons::BROOM.to_owned())
    );
    assert_eq!(
        rail("Select Faint Splats"),
        (None, icons::PUZZLE_PIECE.to_owned())
    );
}

#[test]
fn a_panel_says_what_it_is_and_where_it_goes() {
    let Some(plugin) = load(limits()) else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut about = |id: &str| {
        let panel = (registry.panels_mut().iter())
            .find(|p| p.about().id == id)
            .expect(id);
        let about = panel.about();
        (about.kind, about.order, about.icon.to_owned())
    };
    assert_eq!(
        about("layers"),
        (PanelKind::Page, i32::MAX, icons::STACK.to_owned())
    );
    let (kind, order, _) = about("note");
    assert!(matches!(kind, PanelKind::Section(_)), "{kind:?}");
    assert_eq!(order, 50);
    let mut panels = registry.panels_mut().iter();
    let layers = panels.find(|p| p.about().id == "layers").unwrap();
    assert!(layers.about().help.starts_with("Rename, reorder"));
}

#[test]
fn a_plugin_with_only_menus_has_nothing_else() {
    let host = PluginHost::new(limits()).unwrap();
    let plugin = host.load(&minimal()).expect("it loads");
    assert_eq!(plugin.panels().count(), 0);
    let mut registry = Registry::default();
    registry.register(plugin);
    assert_eq!(registry.menu_items_mut().len(), 1);
    assert!(registry.tools_mut().is_empty());
    assert!(registry.formats().is_empty() && registry.mesh_formats().is_empty());
    // It only reads: the right every plugin has.
    let plugin = host.load(&minimal()).unwrap();
    assert_eq!(plugin.rights(), &BTreeSet::from([Right::Scene]));
    let mut registry = Registry::default();
    registry.register(plugin);
    let mut doc = document();
    // More faint ones, at both ends of a mask's words and of the chunks read.
    let hidden = [30, 33, 63, 96, 65_535, 65_538, 65_568, SPLATS as u32 - 3];
    doc.set_flags(&hidden, SplatState::HIDDEN, true);
    let actions = run_in_app(&mut registry, "Select Faint Splats", &doc).expect("it runs");
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, ToolAction::Say(s) if s.contains("faint")))
    );
    // What it asked for, as the app leaves hidden splats out by itself.
    let asked = the_edit(actions).edit;
    let Edit::Select {
        splats: Splats::Indices(asked),
        ..
    } = &asked
    else {
        panic!("a selection by indices, not {asked:?}");
    };
    let faint = (3..SPLATS as u32).step_by(3);
    let faint: Vec<u32> = faint.filter(|i| !hidden.contains(i)).collect();
    // Without the lists, which are long.
    assert!(
        asked[..] == faint[..],
        "{} splats asked for, not the {} faint ones",
        asked.len(),
        faint.len()
    );
}

#[test]
fn a_plugin_built_for_the_first_contract_is_turned_away_with_why() {
    // The example as built for 0.1.0, which 0.3 hosts don't run.
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/example-0.1.0.wasm");
    let host = PluginHost::new(limits()).unwrap();
    let Err(e) = host.prepare(&fixture) else {
        panic!("a 0.1 plugin is prepared");
    };
    let message = format!("{e:#}");
    // wcmp (the web) says "host error: " first.
    let message = message.strip_prefix("host error: ").unwrap_or(&message);
    assert_eq!(
        message,
        format!(
            "built for version 0.1.0 of the plugin contract, but this app runs plugins built \
             for 0.3 (up to {})",
            gw_plugin_wasm::WIT_VERSION
        )
    );
}

/// A plugin's rights come from what it imports, read before it starts.
#[test]
fn a_plugins_rights_are_read_from_its_imports_before_it_starts() {
    let Some(component) = component() else {
        return;
    };
    let host = PluginHost::new(limits()).unwrap();
    let prepared = host.prepare(component).expect("it's prepared");
    assert_eq!(prepared.file_name(), "gw_wasm_example.wasm");
    // The example edits, runs jobs, reads the files a mesh list names and
    // those the user picks.
    let all = BTreeSet::from(Right::ALL);
    assert_eq!(prepared.rights(), &all);
    let plugin = prepared.start().expect("it starts");
    assert_eq!(plugin.rights(), &all);
    assert!(plugin.run_menu_item("faint", &document()).is_ok());

    // A folder's plugins, prepared in file name order.
    let dir = cache_dir("prepare-dir");
    std::fs::copy(component, dir.join("b.wasm")).unwrap();
    std::fs::copy(minimal(), dir.join("a.wasm")).unwrap();
    std::fs::write(dir.join("notes.txt"), "not a plugin").unwrap();
    let prepared = host.prepare_dir(&dir);
    let found: Vec<_> = prepared
        .iter()
        .map(|(_, p)| {
            let p = p.as_ref().expect("prepared");
            (p.file_name(), p.rights().len())
        })
        .collect();
    assert_eq!(found, [("a.wasm", 1), ("b.wasm", 5)]);
}
