use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use gw_plugin_api::Plugin as _;

use super::super::tests::DroppedPath;
use super::handling::take_plugins;
use super::*;

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|k| k.to_string()).collect()
}

fn host() -> PluginHost {
    PluginHost::new(Default::default()).unwrap()
}

#[test]
fn a_plugin_loads_only_with_every_right_allowed_and_isnt_asked_again_once_refused() {
    let wanted = set(&["scene", "edit"]);
    let approval = |allowed: &[&str], refused: Option<&[&str]>| Approval {
        allowed: set(allowed),
        refused: refused.map(set),
        sha256: Some("allowed".into()),
        ..Approval::default()
    };
    let verdict = |approval: Approval| approval.verdict(&wanted, "allowed");
    assert_eq!(verdict(Approval::default()), Verdict::Ask);
    assert_eq!(verdict(approval(&["scene"], None)), Verdict::Ask);
    let all = ["scene", "edit", "files"];
    assert_eq!(verdict(approval(&all, None)), Verdict::Load);
    let refused = Some(&["scene", "edit"][..]);
    assert_eq!(verdict(approval(&[], refused)), Verdict::Refused);
    // Asking for other rights than those refused asks again...
    let other = Some(&["scene", "edit", "jobs"][..]);
    assert_eq!(verdict(approval(&[], other)), Verdict::Ask);
    // ...or loads, if it asks for no more than was allowed before.
    assert_eq!(verdict(approval(&all, other)), Verdict::Load);

    // Another file is asked about, whatever it asks for; a refusal of
    // the same rights holds.
    let other_file = |approval: Approval| approval.verdict(&wanted, "another");
    assert_eq!(other_file(approval(&all, None)), Verdict::Ask);
    let unhashed = Approval {
        sha256: None,
        ..approval(&all, None)
    };
    assert_eq!(unhashed.verdict(&wanted, "allowed"), Verdict::Ask);
    assert_eq!(other_file(approval(&[], refused)), Verdict::Refused);
}

#[test]
fn another_file_says_what_changed_since_it_was_allowed() {
    let approval = Approval {
        allowed: set(&["scene"]),
        sha256: Some("allowed".into()),
        version: Some("1.0.0".into()),
        ..Approval::default()
    };
    assert_eq!(approval.change("allowed", "1.0.0"), None);
    assert_eq!(
        approval.change("another", "1.1.0").as_deref(),
        Some("Updated from 1.0.0 to 1.1.0 since you allowed it.")
    );
    let changed = Some("Its file changed since you allowed it.");
    assert_eq!(approval.change("another", "1.0.0").as_deref(), changed);
    // Nothing to compare with: no file's hash, or never allowed.
    let unhashed = Approval {
        sha256: None,
        ..approval.clone()
    };
    assert_eq!(unhashed.change("another", "1.1.0"), None);
    let refused = Approval {
        allowed: BTreeSet::new(),
        ..approval
    };
    assert_eq!(refused.change("another", "1.1.0"), None);
}

/// A folder of its own for a test, holding the example plugin.
fn folder_with_example(name: &str) -> Option<PathBuf> {
    let example = super::super::tests::wasm_example()?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/sandboxed-tests")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(example, dir.join("example.wasm")).unwrap();
    Some(dir)
}

type State = (SandboxedPlugins, Option<Decision>);

/// The start-up dialog, drawn for `plugins`.
fn dialog(plugins: SandboxedPlugins) -> Harness<'static, State> {
    Harness::new_ui_state(
        |ui, (plugins, decision): &mut State| {
            if let Some(d) = plugins.prompt_ui(ui.ctx()) {
                *decision = Some(d);
            }
        },
        (plugins, None),
    )
}

/// The Plugins window's list, drawn for `plugins`.
fn list(plugins: SandboxedPlugins) -> Harness<'static, State> {
    Harness::new_ui_state(
        |ui, (plugins, decision): &mut State| {
            if let Some(d) = plugins.list_ui(ui, "", &Registry::default()) {
                *decision = Some(d);
            }
        },
        (plugins, None),
    )
}

/// Whether the Plugins window's switch says the plugin is on.
fn switched_on(harness: &Harness<'_, State>) -> bool {
    use egui_kittest::kittest::NodeT as _;
    let switch = harness.get_by_label("On");
    switch.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// Clicks `label`, and acts on the decision it makes as the app does:
/// a plugin allowed is started and registered (in a registry dropped
/// at once); `None` if nothing starts.
fn click(
    harness: &mut Harness<'_, State>,
    label: &str,
    approvals: &mut Approvals,
) -> Option<Result<(), String>> {
    harness.get_by_label(label).click();
    harness.run_steps(2);
    let (plugins, decision) = harness.state_mut();
    let decision = decision.take().expect("a decision");
    let started = plugins.decide(decision, approvals)?;
    Some(started.map(|started| {
        let key = Registry::default().register(started.plugin);
        plugins.registered(started.index, key);
    }))
}

impl SandboxedPlugins {
    /// Acts on `decision` as the desktop app does: a plugin allowed is
    /// started and returned, for registering; `None` for one to take
    /// out, or for nothing to do.
    fn decide(
        &mut self,
        decision: Decision,
        approvals: &mut Approvals,
    ) -> Option<Result<Started, String>> {
        match self.decided(decision, approvals)? {
            Decided::Start(i, prepared) => Some(self.start_decided(i, prepared)),
            Decided::Unload(..) => None,
        }
    }
}

/// Allows the first plugin, starts it and registers it in `registry`:
/// the key it's registered as.
fn allow_and_register(
    plugins: &mut SandboxedPlugins,
    registry: &mut Registry,
    approvals: &mut Approvals,
) -> PluginKey {
    let started = plugins.decide(Decision::Allow(0), approvals);
    let started = started.expect("started").expect("it starts");
    let key = registry.register(started.plugin);
    plugins.registered(started.index, key);
    key
}

/// A plugin compiled into the app keeps its id from the plugins
/// folder's too.
#[test]
fn a_sandboxed_plugin_cant_take_a_compiled_in_plugins_id() {
    struct Compiled;
    impl gw_plugin_api::Plugin for Compiled {
        fn id(&self) -> &str {
            "gausswerk.example"
        }
        fn name(&self) -> &str {
            "Compiled"
        }
        fn register(&self, _: &mut Registry) {}
    }
    let Some(dir) = folder_with_example("compiled-in") else {
        return;
    };
    let mut registry = Registry::default();
    registry.register(Compiled);
    let plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut Approvals::new(),
    );
    assert!(!plugins.asking);
    let state = &plugins.plugins[0].state;
    assert!(matches!(state, super::State::Clash(with) if with == BUILT_IN));
    std::fs::remove_dir_all(&dir).ok();
}

/// A plugin built into the app starts without a question, and keeps
/// its id from the plugins folder's and from those installed.
#[test]
fn a_built_in_plugin_starts_without_asking_and_keeps_its_id() {
    let Some(dir) = folder_with_example("built-in") else {
        return;
    };
    let bytes = std::fs::read(dir.join("example.wasm")).unwrap();
    let built_in = [BuiltIn {
        file: "example.wasm",
        bytes: bytes.leak(),
    }];
    let mut approvals = Approvals::new();
    let mut registry = Registry::default();
    let plugins = SandboxedPlugins::load(
        host(),
        &built_in,
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    assert_eq!(registry.plugins().count(), 1, "the built-in, started");
    assert!(!plugins.asking);
    assert!(approvals.is_empty(), "nothing asked, nothing kept");
    let mut harness = list(plugins);
    harness.run_steps(2);
    harness.get_by_label(&format!("Not loaded: {BUILT_IN} has the same id."));
    let (plugins, _) = harness.state_mut();
    let why = plugins.install(&dir.join("example.wasm"), &mut approvals);
    let why = why.err().expect("not installed");
    assert!(why.contains(BUILT_IN), "{why}");
    std::fs::remove_dir_all(&dir).ok();
}

const NAME: &str = "WebAssembly Example";
/// The example's id, in its manifest.
const ID: &str = "gausswerk.example";

#[test]
fn a_new_plugin_waits_for_the_user_and_is_remembered_once_allowed() {
    let Some(dir) = folder_with_example("allowed") else {
        return;
    };
    let mut approvals = Approvals::new();
    let mut registry = Registry::default();
    let plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    assert_eq!(registry.plugins().count(), 0, "not started yet");
    assert!(plugins.asking);

    let mut harness = dialog(plugins);
    harness.run_steps(2);
    // Named by its manifest before it has run, with what it says.
    harness.get_by_label(&format!("{NAME} (example.wasm)"));
    harness.get_by_label("gausswerk.example 0.1.0");
    harness.get_by_label("https://github.com/Mistale/gausswerk");
    harness.get_by_label(&format!("• {}", Right::Files.description()));
    harness
        .get_by_label("Why: Its mesh and point lists read the files they name, from their folder.");
    // Everything is new for a new plugin: nothing is marked.
    assert!(harness.query_by_label("(new)").is_none());
    let started = click(&mut harness, "Allow", &mut approvals);
    assert_eq!(started, Some(Ok(())));
    assert!(!harness.state().0.asking, "nothing left to ask about");
    harness.run_steps(2);
    assert!(
        harness.query_by_label("Allow").is_none(),
        "the dialog closed"
    );
    // Kept by its id, with the very file allowed.
    let approval = &approvals[ID];
    assert_eq!(approval.allowed, keys(&BTreeSet::from(Right::ALL)));
    assert_eq!(approval.refused, None);
    assert_eq!(approval.sha256.as_ref().map(String::len), Some(64));
    assert_eq!(approval.version.as_deref(), Some("0.1.0"));

    // The next start: loaded without a question.
    let mut registry = Registry::default();
    let plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    assert_eq!(registry.plugins().count(), 1);
    assert!(!plugins.asking);

    // Taken back in the Plugins window: taken out at once, and the
    // next start leaves it without asking.
    let mut harness = list(plugins);
    harness.run_steps(2);
    harness.get_by_label(NAME);
    assert!(click(&mut harness, "On", &mut approvals).is_none());
    harness.run_steps(2);
    assert!(!switched_on(&harness));
    assert!(approvals[ID].allowed.is_empty());
    let mut registry = Registry::default();
    let plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    assert_eq!(registry.plugins().count(), 0);
    assert!(!plugins.asking);
}

#[test]
fn an_update_asking_for_more_is_asked_about_and_a_refusal_kept() {
    let Some(dir) = folder_with_example("refused") else {
        return;
    };
    // Allowed at 0.0.9, which only read the scene.
    let mut approvals = Approvals::from([(
        ID.to_owned(),
        Approval {
            allowed: set(&["scene"]),
            refused: None,
            sha256: Some("an earlier file".into()),
            version: Some("0.0.9".into()),
        },
    )]);
    let mut registry = Registry::default();
    let plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    assert_eq!(registry.plugins().count(), 0);
    let mut harness = dialog(plugins);
    harness.run_steps(2);
    harness.get_by_label("Updated from 0.0.9 to 0.1.0 since you allowed it.");
    // All but Scene are new.
    assert_eq!(
        harness.query_all_by_label("(new)").count(),
        Right::ALL.len() - 1
    );
    assert!(click(&mut harness, "Don't allow", &mut approvals).is_none());
    let approval = &approvals[ID];
    assert_eq!(approval.allowed, set(&["scene"]), "kept");
    assert_eq!(approval.refused, Some(keys(&BTreeSet::from(Right::ALL))));

    // The next start doesn't ask; the Plugins window can still allow it.
    let mut registry = Registry::default();
    let plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    assert_eq!(registry.plugins().count(), 0);
    assert!(!plugins.asking);
    let mut harness = list(plugins);
    harness.run_steps(2);
    assert!(!switched_on(&harness));
    let started = click(&mut harness, "On", &mut approvals);
    assert!(matches!(started, Some(Ok(_))));
    harness.run_steps(2);
    assert!(switched_on(&harness));
    assert!(
        harness
            .query_by_label_contains("since you allowed")
            .is_none()
    );
    let approval = &approvals[ID];
    assert_eq!(approval.refused, None);
    assert_eq!(approval.version.as_deref(), Some("0.1.0"));
}

/// `component` with a custom section added at its end: another file,
/// the same plugin.
fn changed(component: &[u8]) -> Vec<u8> {
    let (name, payload) = (b"padding", b"x");
    let size = 1 + name.len() + payload.len();
    let mut bytes = component.to_vec();
    bytes.extend([0, size as u8, name.len() as u8]);
    bytes.extend(name.iter().chain(payload));
    bytes
}

#[test]
fn a_plugin_is_known_by_its_id_and_the_file_allowed_by_its_hash() {
    let Some(dir) = folder_with_example("by-id") else {
        return;
    };
    let mut approvals = Approvals::new();
    let mut registry = Registry::default();
    let mut plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    let started = plugins.decide(Decision::Allow(0), &mut approvals);
    assert!(matches!(started, Some(Ok(_))));
    let load = |approvals: &mut Approvals| {
        let mut registry = Registry::default();
        let plugins =
            SandboxedPlugins::load(host(), &[], Some(dir.clone()), &mut registry, approvals);
        (registry.plugins().count(), plugins)
    };

    // Renamed, the same file: loaded without a question.
    let (example, renamed) = (dir.join("example.wasm"), dir.join("renamed.wasm"));
    std::fs::rename(&example, &renamed).unwrap();
    let (loaded, plugins) = load(&mut approvals);
    assert_eq!(loaded, 1);
    assert!(!plugins.asking);

    // Another file with its id (rebuilt, or one that only says it's
    // this plugin), asking for no more: asked about, with why.
    let bytes = std::fs::read(&renamed).unwrap();
    std::fs::write(&renamed, changed(&bytes)).unwrap();
    let (loaded, plugins) = load(&mut approvals);
    assert_eq!(loaded, 0);
    assert!(plugins.asking);
    let mut harness = dialog(plugins);
    harness.run_steps(2);
    harness.get_by_label("Its file changed since you allowed it.");
    assert!(harness.query_by_label("(new)").is_none(), "no new rights");

    // Two files with one id: the first by name is the plugin, the
    // other isn't loaded (nor asked about).
    std::fs::write(&example, &bytes).unwrap();
    let (loaded, plugins) = load(&mut approvals);
    assert_eq!(loaded, 1, "example.wasm, as allowed");
    assert!(!plugins.asking);
    let mut harness = list(plugins);
    harness.run_steps(2);
    harness.get_by_label("Not loaded: example.wasm has the same id.");
    assert!(harness.query_by_label("Allow").is_none());
}

#[test]
fn a_plugin_installed_is_copied_into_the_folder_and_asked_about() {
    let Some(from) = folder_with_example("install-from") else {
        return;
    };
    let to = from.with_file_name("install-to");
    let _ = std::fs::remove_dir_all(&to);
    let mut approvals = Approvals::new();
    let mut registry = Registry::default();
    // No folder yet: it's made by the first install.
    let mut plugins =
        SandboxedPlugins::load(host(), &[], Some(to.clone()), &mut registry, &mut approvals);
    let example = from.join("example.wasm");
    let bytes = std::fs::read(&example).unwrap();

    // Not a plugin, or one that doesn't load: nothing is copied.
    let error = |plugins: &mut SandboxedPlugins, approvals: &mut Approvals, path: &Path| {
        plugins.install(path, approvals).err().expect("an error")
    };
    let readme = from.join("readme.txt");
    std::fs::write(&readme, "hello").unwrap();
    let why = error(&mut plugins, &mut approvals, &readme);
    assert_eq!(why, "readme.txt isn't a plugin: they're .wasm files.");
    let broken = from.join("broken.wasm");
    std::fs::write(&broken, "not a component").unwrap();
    let why = error(&mut plugins, &mut approvals, &broken);
    assert!(
        why.starts_with("broken.wasm isn't a plugin the app can load"),
        "{why}"
    );
    assert!(!to.join("broken.wasm").exists());

    // A new plugin: copied, and asked about.
    let installed = plugins.install(&example, &mut approvals);
    assert!(matches!(installed, Ok(Installed::Waiting(ref n)) if n == NAME));
    assert_eq!(std::fs::read(to.join("example.wasm")).unwrap(), bytes);
    assert!(plugins.asking);
    let installed = plugins.install(&example, &mut approvals);
    assert!(
        matches!(installed, Ok(Installed::Already(_))),
        "the same file"
    );
    let mut harness = dialog(plugins);
    harness.run_steps(2);
    let started = click(&mut harness, "Allow", &mut approvals);
    assert!(matches!(started, Some(Ok(_))));
    let (mut plugins, _) = harness.into_state();

    // An update, from a file named otherwise: into the plugin's file,
    // and asked about, while the version before runs on until then.
    let newer = from.join("example-newer.wasm");
    std::fs::write(&newer, changed(&bytes)).unwrap();
    let running = plugins.plugins[0].running().expect("it runs");
    let installed = plugins.install(&newer, &mut approvals);
    assert!(matches!(installed, Ok(Installed::Waiting(_))));
    assert_eq!(
        plugins.plugins[0].running(),
        Some(running),
        "the one before"
    );
    assert_eq!(
        std::fs::read(to.join("example.wasm")).unwrap(),
        changed(&bytes)
    );
    assert!(!to.join("example-newer.wasm").exists());
    let mut registry = Registry::default();
    let mut plugins =
        SandboxedPlugins::load(host(), &[], Some(to.clone()), &mut registry, &mut approvals);
    assert_eq!(registry.plugins().count(), 0);
    assert!(plugins.asking);

    // Waiting, it's swapped at once: here for the file allowed before,
    // which starts.
    let installed = plugins.install(&example, &mut approvals);
    let Ok(Installed::Started(started)) = installed else {
        panic!("started");
    };
    assert_eq!(started.plugin.name(), NAME);
    assert!(!plugins.any_waiting());
    assert_eq!(plugins.plugins.len(), 1);
    assert_eq!(std::fs::read(to.join("example.wasm")).unwrap(), bytes);

    // Another plugin with its file name is left alone.
    let other = from.with_file_name("install-other");
    let _ = std::fs::remove_dir_all(&other);
    std::fs::create_dir_all(&other).unwrap();
    let minimal = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../gw-plugin-wasm/tests/fixtures/minimal-0.3.0.wasm");
    std::fs::copy(minimal, other.join("example.wasm")).unwrap();
    let why = error(&mut plugins, &mut approvals, &other.join("example.wasm"));
    assert!(
        why.starts_with("Another plugin is installed as example.wasm"),
        "{why}"
    );
}

#[test]
fn a_plugin_removed_is_deleted_and_forgotten() {
    let (Some(dir), Some(from)) = (
        folder_with_example("removed"),
        folder_with_example("removed-from"),
    ) else {
        return;
    };
    let source = from.join("example.wasm");
    let mut approvals = Approvals::new();
    let mut registry = Registry::default();
    let mut plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    let key = allow_and_register(&mut plugins, &mut registry, &mut approvals);
    assert!(approvals.contains_key(ID));

    // Asked first: Cancel leaves it.
    let mut harness = list(plugins);
    harness.run_steps(2);
    let ask = |harness: &mut Harness<'_, State>| {
        harness.get_by_label("Remove…").click();
        harness.run_steps(2);
        harness.get_by_label_contains(&format!("Remove {NAME}?"));
    };
    ask(&mut harness);
    harness.get_by_label("Cancel").click();
    harness.run_steps(2);
    assert_eq!(harness.state().1, None);
    ask(&mut harness);
    harness.get_by_label("Remove").click();
    harness.run_steps(2);
    assert_eq!(harness.state_mut().1.take(), Some(Decision::Remove(0)));

    // Running: its file deleted, its rights forgotten, and its key
    // handed back, for the app to take it out. No longer listed.
    let (mut plugins, _) = harness.into_state();
    let removed = plugins.remove(0, &mut approvals);
    assert_eq!(removed, Some(Ok((NAME.to_owned(), Some(key)))));
    assert!(!dir.join("example.wasm").exists());
    assert!(!approvals.contains_key(ID));
    assert_eq!(plugins.remove(0, &mut approvals), None, "removed already");
    let mut harness = list(plugins);
    harness.run_steps(2);
    harness.get_by_label_contains("No plugins installed");

    // Installed again at once, it's asked about as a new plugin.
    let (mut plugins, _) = harness.into_state();
    let installed = plugins.install(&source, &mut approvals);
    assert!(matches!(installed, Ok(Installed::Waiting(_))));
    assert!(plugins.asking);
    assert!(dir.join("example.wasm").exists());

    // Not running: nothing to take out, nor left to ask about.
    let removed = plugins.remove(1, &mut approvals);
    assert_eq!(removed, Some(Ok((NAME.to_owned(), None))));
    assert!(!plugins.asking);

    // The next start: it's gone.
    let mut registry = Registry::default();
    let plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    assert_eq!(registry.plugins().count(), 0);
    assert!(plugins.plugins.is_empty());
}

/// Taking back a running plugin's rights hands back its key, for the
/// app to take it out; allowed again, it starts from its file, if
/// that's still the one allowed.
#[test]
fn a_plugin_no_longer_allowed_stops_and_starts_again_from_its_file() {
    let Some(dir) = folder_with_example("revoked") else {
        return;
    };
    let mut approvals = Approvals::new();
    let mut registry = Registry::default();
    let mut plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    let key = allow_and_register(&mut plugins, &mut registry, &mut approvals);

    let mut harness = list(plugins);
    harness.run_steps(2);
    harness.get_by_label("On").click();
    harness.run_steps(2);
    let (plugins, decision) = harness.state_mut();
    let decision = decision.take().expect("a decision");
    let decided = plugins.decided(decision, &mut approvals);
    assert!(matches!(decided, Some(Decided::Unload(k, ref name)) if k == key && name == NAME));
    assert!(approvals[ID].allowed.is_empty());
    harness.run_steps(2);
    assert!(!switched_on(&harness));

    // Allowed again: started from its file, without being asked.
    let started = click(&mut harness, "On", &mut approvals);
    assert_eq!(started, Some(Ok(())));
    harness.run_steps(2);
    assert!(switched_on(&harness));

    // Not if its file changed meanwhile: that file wasn't allowed.
    let (mut plugins, _) = harness.into_state();
    let decided = plugins.decided(Decision::Revoke(0), &mut approvals);
    assert!(matches!(decided, Some(Decided::Unload(..))));
    let file = dir.join("example.wasm");
    std::fs::write(&file, changed(&std::fs::read(&file).unwrap())).unwrap();
    let started = plugins.decide(Decision::Allow(0), &mut approvals);
    let why = started.and_then(Result::err);
    assert_eq!(
        why.as_deref(),
        Some("Its file changed since it was allowed.")
    );
    assert!(matches!(plugins.plugins[0].state, super::State::Failed(_)));
    std::fs::remove_dir_all(&dir).ok();
}

/// Reloading starts the file allowed again, in place of the one
/// running; a changed file is asked about while the one running runs
/// on, and refused, takes that out.
#[test]
fn a_plugin_reloaded_restarts_or_is_asked_about_if_its_file_changed() {
    let Some(dir) = folder_with_example("reloaded") else {
        return;
    };
    let mut approvals = Approvals::new();
    let mut registry = Registry::default();
    let mut plugins = SandboxedPlugins::load(
        host(),
        &[],
        Some(dir.clone()),
        &mut registry,
        &mut approvals,
    );
    let key = allow_and_register(&mut plugins, &mut registry, &mut approvals);

    let mut harness = list(plugins);
    harness.run_steps(2);
    harness.get_by_label("Reload").click();
    harness.run_steps(2);
    assert_eq!(harness.state_mut().1.take(), Some(Decision::Reload(0)));
    let (mut plugins, _) = harness.into_state();

    // The file allowed: started at once, to take the running one's place.
    let Ok(Installed::Started(started)) = plugins.reload(0, &mut approvals) else {
        panic!("started");
    };
    assert_eq!(plugins.replaced(started.index), Some(key));
    registry.unregister(key);
    let key = registry.register(started.plugin);
    plugins.registered(started.index, key);

    // A changed file: asked about while the one running runs on, which
    // goes once it's refused.
    let file = dir.join("example.wasm");
    std::fs::write(&file, changed(&std::fs::read(&file).unwrap())).unwrap();
    let reloaded = plugins.reload(0, &mut approvals);
    assert!(matches!(reloaded, Ok(Installed::Waiting(ref n)) if n == NAME));
    assert!(plugins.asking);
    assert_eq!(plugins.plugins[0].running(), Some(key));
    let decided = plugins.decided(Decision::Refuse(0), &mut approvals);
    assert!(matches!(decided, Some(Decided::Unload(k, _)) if k == key));
    assert_eq!(plugins.plugins[0].running(), None);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn plugins_dropped_are_taken_from_the_files_dropped() {
    let handle = |p: &str| DroppedPath::handle(Path::new(p));
    let mut dropped = vec![handle("a.wasm"), handle("scan.ply"), handle("B.WASM")];
    let plugins: Vec<_> = (take_plugins(&mut dropped).iter())
        .map(|file| file.path().to_owned())
        .collect();
    assert_eq!(plugins, [PathBuf::from("a.wasm"), PathBuf::from("B.WASM")]);
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].path(), Path::new("scan.ply"));
}
