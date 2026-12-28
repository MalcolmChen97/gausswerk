//! The conventions in AGENTS.md that a test can check, so they don't rest
//! on anyone's memory: which crates may depend on which, what plugins' code
//! may keep, where shared code lives, and that the plugin guide covers the
//! API. They read the sources as text, which is enough for rules about
//! names and quick enough to run with every `cargo test`.
//!
//! Each list of exceptions gives a reason for every entry: add one only
//! with a reason, and take it off when the reason goes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod diagrams;
mod enums;
mod forms;
mod guide;
mod sources;
mod wit;

use self::sources::*;

/// Every crate takes the lint levels set once, with their reasons, in the
/// root manifest's `[workspace.lints]`: a crate without `[lints] workspace
/// = true` would quietly lint by clippy's defaults instead.
#[test]
fn crates_take_the_workspace_lints() {
    let crates = crates();
    assert!(crates.len() > 30, "only {} crates found", crates.len());
    for (name, dir) in crates {
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml"))
            .unwrap()
            .replace("\r\n", "\n");
        assert!(
            manifest.contains("\n[lints]\nworkspace = true\n"),
            "{name}'s Cargo.toml needs `[lints]` with `workspace = true`"
        );
    }
}

/// The crates without UI turn on `clippy::excessive_nesting` at their
/// roots: the workspace leaves it off, as in UI code it flags egui's nested
/// closures (the root `Cargo.toml` says so), and a new crate would
/// otherwise go without it.
#[test]
fn crates_without_ui_lint_nesting() {
    let crates: BTreeMap<_, _> = crates().into_iter().collect();
    let mut checked = 0;
    for (name, dir) in &crates {
        if links_egui(name, false, &crates) {
            continue;
        }
        let roots = ["src/lib.rs", "src/main.rs"].map(|r| dir.join(r));
        for root in roots.iter().filter(|r| r.exists()) {
            let text = std::fs::read_to_string(root).unwrap();
            assert!(
                text.contains("#![warn(clippy::excessive_nesting)]"),
                "{name} has no UI, so {} needs `#![warn(clippy::excessive_nesting)]`",
                root.display()
            );
            checked += 1;
        }
    }
    assert!(checked >= 8, "only {checked} crate roots without UI found");
}

/// Whether the crate `name` links egui, itself or through another of ours:
/// with its optional dependencies, which its default features are taken to
/// turn on, unless it's taken without those (`bare`).
fn links_egui(name: &str, bare: bool, crates: &BTreeMap<String, PathBuf>) -> bool {
    crates.get(name).is_some_and(|dir| {
        dependencies(&dir.join("Cargo.toml"))
            .iter()
            .filter(|dep| dep.linked && !(bare && dep.optional))
            .any(|dep| {
                dep.name.contains("egui")
                    || dep.name == "eframe"
                    || links_egui(&dep.name, dep.bare, crates)
            })
    })
}

/// `gwcli` runs where there's no window, so it, and what of the plugins it
/// loads, keeps to the part of the plugin contract that needs none.
#[test]
fn gwcli_links_no_ui() {
    let crates: BTreeMap<_, _> = crates().into_iter().collect();
    assert!(
        links_egui("gw-plugin-api", false, &crates),
        "the check finds none"
    );
    for name in ["gw-cli", "gw-plugin-headless"] {
        assert!(crates.contains_key(name), "no crate {name}");
        assert!(
            !links_egui(name, false, &crates),
            "{name} links egui, by its dependencies: what it needs of the plugin API \
             belongs in gw-plugin-headless"
        );
    }
}

/// Every module opens with what it's for, in a module doc (`//!`): the first
/// thing a reader of the file meets (AGENTS.md, "Docs"). Test modules are
/// left out, as their parents say what they test.
#[test]
fn modules_say_what_they_are_for() {
    let files: Vec<_> = rust_files(&root().join("crates"))
        .into_iter()
        .filter(|f| !is_test_file(f))
        .collect();
    assert!(files.len() > 200, "only {} modules found", files.len());
    let missing: Vec<_> = files
        .iter()
        .filter(|f| {
            let text = std::fs::read_to_string(f).unwrap();
            !text.lines().any(|l| l.starts_with("//!"))
        })
        .map(|f| f.display().to_string())
        .collect();
    assert!(
        missing.is_empty(),
        "modules without a module doc (`//!`):\n{}",
        missing.join("\n")
    );
}

/// The longest a file may be, in lines before its test module: a reader
/// takes in a whole file to change one thing in it. Held where the code
/// stood when it was set and lowered as the files over it are split, as
/// `clippy.toml`'s thresholds are.
const MAX_FILE_LINES: usize = 1000;

/// Files longer than [`MAX_FILE_LINES`], each with why.
const LONG_FILES: &[(&str, &str)] = &[];

/// Files stay within [`MAX_FILE_LINES`], but for [`LONG_FILES`], which
/// are taken off the list once they're split.
#[test]
fn files_stay_short() {
    let root = root();
    let long: Vec<_> = rust_files(&root.join("crates"))
        .into_iter()
        .filter(|f| !is_test_file(f))
        .filter_map(|f| {
            let lines = code(&f).lines().count();
            let name = f
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (lines > MAX_FILE_LINES).then_some((name, lines))
        })
        .collect();
    let over: Vec<_> = long
        .iter()
        .filter(|(name, _)| !LONG_FILES.iter().any(|(f, _)| f == name))
        .map(|(name, lines)| format!("{name}: {lines} lines"))
        .collect();
    assert!(
        over.is_empty(),
        "files over {MAX_FILE_LINES} lines before their test module (split them):\n{}",
        over.join("\n")
    );
    let short: Vec<_> = LONG_FILES
        .iter()
        .filter(|(f, _)| !long.iter().any(|(name, _)| name == f))
        .map(|(f, _)| *f)
        .collect();
    assert!(
        short.is_empty(),
        "files in LONG_FILES within {MAX_FILE_LINES} lines now (take them off):\n{}",
        short.join("\n")
    );
}

/// The app doesn't find plugins' tools, panels or menu items by name or id: a
/// third party's couldn't be offered that way, and a renamed one would
/// go missing without a word. So no string in its code (outside tests)
/// holds a built-in one's id, or starts with its name (a hover text "Frame
/// Selection (F)" would copy the item's name and its shortcut too), and none is
/// compared with an item's name; plugins say what they want shown where, as
/// [`gw_plugin_api::MenuAbout::selection_bar`] does.
///
/// Names of one word aren't looked for ("Light", "Copy"): the app's own texts
/// use such words too, so a plugin would fail this by naming its tool with one.
#[test]
fn the_app_names_no_plugin_items() {
    let mut registry = super::plugins::registry();
    let mut names = BTreeSet::new();
    for plugin in registry.plugins() {
        names.extend(plugin.tools.into_iter().chain(plugin.panels));
        names.extend(plugin.menu_items);
    }
    let names: Vec<String> = (names.into_iter())
        .filter(|name| name.contains(' '))
        .map(str::to_owned)
        .collect();
    let (tools, panels, items) = (
        registry.tools_mut().len(),
        registry.panels_mut().len(),
        registry.menu_items_mut().len(),
    );
    let ids: Vec<String> = (0..tools)
        .map(|i| registry.tool_id(i))
        .chain((0..panels).map(|i| registry.panel_id(i)))
        .chain((0..items).map(|i| registry.menu_item_id(i)))
        .collect();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let app = src.join("app");
    let here = |f: &Path| f == app.join("conventions.rs") || f.starts_with(app.join("conventions"));
    let mut found = Vec::new();
    for (file, code) in code_under(&src).into_iter().filter(|(f, _)| !here(f)) {
        for (line, text) in string_literals(&code) {
            let names_one = names.iter().any(|name| {
                let rest = text.strip_prefix(name.as_str());
                rest.is_some_and(|r| r.is_empty() || r.starts_with([' ', '(']))
            });
            if names_one || ids.iter().any(|id| text.contains(id.as_str())) {
                found.push(format!("{}:{line}: \"{text}\"", file.display()));
            }
        }
        for (n, line) in code.lines().enumerate() {
            if ["about().name == \"", "about().name != \""]
                .iter()
                .any(|compared| line.contains(compared))
            {
                found.push(format!("{}:{}: {}", file.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "the app names plugin items:\n{}",
        found.join("\n")
    );
}

/// Crates of the app that plugins' tests (dev-dependencies, which the
/// plugin doesn't link) may use: gw-render and `crates/gpu/`, for tests of what the app does
/// on the GPU for a plugin (Splats from Mesh bakes with views, and draws what
/// it trained), which the API only asks for; gw-session, to run a panel's,
/// tool's or menu item's code and see the edit it makes.
const TEST_ONLY: &[&str] = &["gw-gpu*", "gw-render", "gw-session"];

/// The built-in plugins keep to the seams a third party's plugin has:
/// each depends on the plugin API, or its headless part (and, for files, gw-io, and for
/// algorithms others run too, crates in `crates/ops/`) but on no other
/// crate of the app and no other plugin, and the app reaches them only
/// through the registry, naming them nowhere: build.rs writes
/// [`super::plugins::registry`]'s list from the features on. Shared code goes in `gw-plugin-kit`
/// (its `widgets`, say) instead, which itself builds on the plugin API
/// alone, so it can't grow into a second API reaching into the app. The
/// ops crates are headless: on gw-core (and other ops crates) alone, gw-io
/// only for their examples. A feature's work on the GPU, in `crates/gpu/`,
/// is on the renderer and never the other way round, so the renderer
/// doesn't grow with every feature. The session is on the API and gw-core alone:
/// without the window and the renderer, a test can edit with neither.
#[test]
fn builtin_plugins_keep_to_the_plugin_api() {
    let root = root();
    let plugin = [
        "gw-plugin-api",
        "gw-plugin-headless",
        "gw-plugin-kit",
        "gw-io",
        "gw-op-*",
    ];
    let op = ["gw-core", "gw-io", "gw-op-*"];
    let gpu = ["gw-core", "gw-gpu*", "gw-render"];
    // The last two for its tests on real scenes.
    let render = ["gw-core", "gw-gpu", "gw-io", "gw-op-*"];
    let kit = ["gw-plugin-api", "gw-core", "gw-maths"];
    let session = ["gw-plugin-api", "gw-core"];
    let mut checked = BTreeMap::<&str, usize>::new();
    for (name, dir) in crates() {
        let (kind, allowed): (_, &[&str]) = if dir.parent() == Some(&root.join("crates/plugins")) {
            ("plugins", &plugin)
        } else if dir.parent() == Some(&root.join("crates/ops")) {
            ("ops", &op)
        } else if dir.parent() == Some(&root.join("crates/gpu")) {
            ("gpu", &gpu)
        } else if name == "gw-render" {
            ("render", &render)
        } else if name == "gw-plugin-kit" {
            ("kit", &kit)
        } else if name == "gw-session" {
            ("session", &session)
        } else {
            continue;
        };
        *checked.entry(kind).or_default() += 1;
        // A trailing `*` takes any name it starts.
        let among = |list: &[&str], dep: &str| {
            list.iter().any(|a| match a.strip_suffix('*') {
                Some(prefix) => dep.starts_with(prefix),
                None => dep == *a,
            })
        };
        for dep in dependencies(&dir.join("Cargo.toml")) {
            let ours = dep.name.starts_with("gw-") || dep.name == "gausswerk";
            assert!(
                !ours || among(allowed, &dep.name) || (!dep.linked && among(TEST_ONLY, &dep.name)),
                "{name} depends on {}: it may use only {allowed:?}",
                dep.name
            );
        }
    }
    assert_eq!(
        checked.len(),
        6,
        "not all kinds of crate found: {checked:?}"
    );

    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // The registry, and these tests, which say the crates' prefix; and the
    // tests that give the app the example plugin, as a program of its own
    // does.
    let named = [
        "app/plugins.rs",
        "app/conventions.rs",
        "app/tests/third_party_plugins.rs",
    ]
    .map(|f| src.join(f));
    // `gw_plugin_wasm` is the sandbox host, not a plugin.
    let not_plugins = ["gw_plugin_api", "gw_plugin_kit", "gw_plugin_wasm"];
    for file in rust_files(&src).into_iter().filter(|f| !named.contains(f)) {
        let text = std::fs::read_to_string(&file).unwrap();
        for (at, _) in text.match_indices("gw_plugin_") {
            let name: String = text[at..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            assert!(
                not_plugins.contains(&name.as_str()),
                "{} names the plugin crate {name}: reach plugins through the registry",
                file.display()
            );
        }
    }
}

/// The ops crates the app runs itself, each with what for. An algorithm a
/// plugin's feature needs runs in that plugin (as a job, say), even when
/// the app could call it more easily: an op here is for the app's own
/// features. Its tests may use any (dev-dependencies).
const APP_OPS: &[(&str, &str)] = &[(
    "gw-op-collision",
    "walk mode, whose camera stops at the scene's surfaces",
)];

#[test]
fn the_app_runs_only_its_own_ops() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let ops: BTreeSet<_> = dependencies(&manifest)
        .into_iter()
        .filter(|d| d.linked && d.name.starts_with("gw-op-"))
        .map(|d| d.name)
        .collect();
    for op in &ops {
        assert!(
            APP_OPS.iter().any(|(listed, _)| listed == op),
            "the app depends on {op}: a plugin's algorithm runs in its plugin, \
             through the API. If it's for the app's own feature, add it to APP_OPS \
             with what for"
        );
    }
    for (op, _) in APP_OPS {
        assert!(
            ops.contains(*op),
            "APP_OPS lists {op}, which the app no longer uses"
        );
    }
}

/// The libraries the built-in plugins may link besides our crates, each
/// with what for. The API re-exports egui, glam, serde and the gizmo
/// crate, so most plugins need none; the app's own (wgpu, eframe,
/// egui-wgpu) never: what a plugin needs of those goes through a seam in
/// the API. Their tests may use any (dev-dependencies).
const PLUGIN_LIBRARIES: &[(&str, &str)] = &[("rayon", "parallel loops")];

/// [`PLUGIN_LIBRARIES`] for gw-plugin-kit.
const KIT_LIBRARIES: &[(&str, &str)] = &[
    ("egui", "the widgets, at the version the API re-exports"),
    ("glam", "the maths, at the version the API re-exports"),
    ("mint", "the maths types transform-gizmo-egui takes"),
    ("transform-gizmo-egui", "the gizmo helper (`gizmo`)"),
    ("rayon", "parallel loops (the surface pickers')"),
];

/// [`PLUGIN_LIBRARIES`] for gw-session: a window (eframe) or a GPU (wgpu)
/// would come this way.
const SESSION_LIBRARIES: &[(&str, &str)] =
    &[("glam", "the maths, at the version the API re-exports")];

#[test]
fn plugins_link_only_listed_libraries() {
    let root = root();
    for (name, dir) in crates() {
        let listed = if dir.parent() == Some(&root.join("crates/plugins")) {
            PLUGIN_LIBRARIES
        } else if name == "gw-plugin-kit" {
            KIT_LIBRARIES
        } else if name == "gw-session" {
            SESSION_LIBRARIES
        } else {
            continue;
        };
        for dep in dependencies(&dir.join("Cargo.toml")) {
            let ours = dep.name.starts_with("gw-");
            assert!(
                !dep.linked || ours || listed.iter().any(|(l, _)| *l == dep.name),
                "{name} links {}, which isn't on its list in {}: add it there with \
                 what for, unless it's one of the app's own (reach those through the API)",
                dep.name,
                file!()
            );
        }
    }
}

/// The plugin API, the kit and the built-in plugins as folders.
fn plugin_side() -> Vec<PathBuf> {
    let root = root();
    let mut dirs = vec![
        root.join("crates/gw-plugin-api"),
        root.join("crates/gw-plugin-headless"),
        root.join("crates/gw-plugin-kit"),
    ];
    dirs.extend(
        crates()
            .into_iter()
            .map(|(_, d)| d)
            .filter(|d| d.parent() == Some(&root.join("crates/plugins"))),
    );
    dirs
}

/// Plugins share state only through the document and the API: a global is
/// one for every instance of a plugin (and for every test at once), and a
/// downcast reaches past the API to the type behind a trait object.
#[test]
fn plugin_code_keeps_no_global_state() {
    let banned = [
        "static",
        "thread_local!",
        "OnceLock",
        "OnceCell",
        "LazyLock",
        "lazy_static",
        "TypeId",
        "dyn Any",
        "downcast",
    ];
    // Lines that may, by their start, each with why.
    let allowed = [(
        "static NEXT: std::sync::atomic::AtomicU64",
        "`StepKey::new`'s counter, so keys are unique across plugins",
    )];
    for dir in plugin_side() {
        for (file, code) in code_under(&dir.join("src")) {
            for (n, line) in code.lines().enumerate() {
                if allowed
                    .iter()
                    .any(|(start, _)| line.trim_start().starts_with(start))
                {
                    continue;
                }
                // `'static`, a lifetime, is fine.
                let line = line.replace("'static", "");
                if let Some(found) = banned.iter().find(|b| has_word(&line, b)) {
                    panic!(
                        "{}:{}: `{found}`: plugins keep their state in themselves, and \
                         share it through the document and the API",
                        file.display(),
                        n + 1
                    );
                }
            }
        }
    }
}

/// Settings reach plugins through the API (`save_settings`), files through
/// formats and dialogs: environment variables are for tests on real scenes
/// (`GAUSSWERK_TEST_*`) only.
#[test]
fn plugins_read_environment_variables_in_tests_only() {
    for dir in plugin_side() {
        for (file, code) in code_under(&dir.join("src")) {
            if let Some(n) = code.lines().position(|l| l.contains("env::var")) {
                panic!(
                    "{}:{}: reads an environment variable outside its tests",
                    file.display(),
                    n + 1
                );
            }
        }
    }
}

/// The renderer names no feature, so it doesn't grow with every one: a
/// feature's GPU work is a crate in `crates/gpu/`, on seams that say what they
/// do and not for whom. Neither its code nor its comments (nor gw-gpu's) name a
/// built-in plugin, or use a module of gw-core named as one.
#[test]
fn the_renderer_names_no_feature() {
    // Plugins named as something the document has, each with why it's drawn.
    let drawn = [
        (
            "attributes",
            "what gw-core works out of a splat, which selections and histograms ask for",
        ),
        ("capture", "a layer's cameras, whose views are rendered"),
        ("crop", "a layer's, cutting what's drawn of it"),
        (
            "lattice",
            "an edit of gw-core's (`Edit::Deform`), which any plugin can preview: where a \
             splat is has to be the same for drawing, selecting, picking and shadows",
        ),
        ("lighting", "the scene's, which everything is lit by"),
    ];
    assert!(names_feature("// as the Paint tool's edit does", "paint"));
    assert!(!names_feature("// Paint the splats first", "paint"));
    let root = root();
    let names: Vec<String> = std::fs::read_dir(root.join("crates/plugins"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !drawn.iter().any(|(d, _)| d == name))
        .collect();
    let mut found = Vec::new();
    let mut read = 0;
    for dir in ["crates/gw-render/src", "crates/gw-gpu/src"] {
        for file in files_with(&root.join(dir), &["rs", "wgsl"]) {
            if is_test_file(&file) {
                continue;
            }
            read += 1;
            let text = std::fs::read_to_string(&file).unwrap();
            // Without the test module: as many lines as its code has.
            let lines = code(&file).lines().count();
            for (n, line) in text.lines().take(lines).enumerate() {
                if names.iter().any(|name| names_feature(line, name)) {
                    found.push(format!("{}:{}: {}", file.display(), n + 1, line.trim()));
                }
            }
        }
    }
    assert!(read > 60, "only {read} files read");
    assert!(
        found.is_empty(),
        "the renderer names features (say what it does, not for whom; a feature's own \
         passes go in `crates/gpu/`):\n{}",
        found.join("\n")
    );
}

/// Whether `line` names the plugin whose folder is `name`: by its module of
/// gw-core, its crate, or as a title within a sentence ("the Paint tool"),
/// where a capital isn't the sentence's own.
fn names_feature(line: &str, name: &str) -> bool {
    let module = name.replace('-', "_");
    if has_word(line, &format!("gw_core::{module}")) || line.contains(&format!("gw-plugin-{name}"))
    {
        return true;
    }
    let mut title = name.replace('-', " ");
    title[..1].make_ascii_uppercase();
    line.match_indices(&title).any(|(at, _)| {
        let before = line[..at].strip_suffix(' ').unwrap_or("");
        before.ends_with(|c: char| c.is_alphanumeric() || c == ',') && has_word(&line[at..], &title)
    })
}

/// A public module of gw-core (or gw-plugin-kit) that only one crate uses
/// belongs in that crate (AGENTS.md, "Architecture rules"): gw-core is the
/// data model and what several crates share, the kit what several plugins
/// do. One that no other crate uses needn't be public. Tests don't count
/// as users: a module the app's tests reach is still one plugin's.
#[test]
fn shared_modules_have_two_users() {
    // Modules one crate may use alone, each with why.
    let alone = [
        (
            "formats",
            "the app alone picks a file's format, but the formats plugin's and sandboxed \
             plugins' tests read files through that dispatch, which they can't reach in the app",
        ),
        (
            "dropping",
            "the kit is its other user: a form's items are dropped as the layer list's rows are",
        ),
    ];
    let crates = crates();
    let mut found = Vec::new();
    for (owner, prefix) in [
        ("gw-core", "gw_core::"),
        ("gw-plugin-kit", "gw_plugin_kit::"),
    ] {
        let (_, dir) = crates.iter().find(|(name, _)| name == owner).unwrap();
        let lib = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        let modules: BTreeSet<&str> = lib
            .lines()
            .filter_map(|l| l.strip_prefix("pub mod ")?.strip_suffix(';'))
            .collect();
        // Module → the crates whose code names it.
        let mut users = BTreeMap::<String, BTreeSet<&str>>::new();
        for (name, dir) in crates.iter().filter(|(name, _)| name != owner) {
            for (_, code) in code_under(&dir.join("src")) {
                for module in names_under(&code, prefix) {
                    users.entry(module).or_default().insert(name);
                }
            }
        }
        for module in modules
            .iter()
            .filter(|m| !alone.iter().any(|(a, _)| a == *m))
        {
            let by = users.get(*module).cloned().unwrap_or_default();
            if by.len() < 2 {
                found.push(format!("{owner}'s `{module}`, used by {by:?}"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "modules only one crate uses, outside tests (move each into that crate, \
         make it private if none uses it, or list it with why):\n{}",
        found.join("\n")
    );
}

/// The string literal at the start of `text` (after spaces), as shown: line
/// continuations joined, escapes kept. `None` when `text` doesn't start with
/// one or the literal isn't all of the argument (`format!`, `concat`, a call).
fn literal_argument(text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix('"')?;
    let mut shown = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let after = chars.as_str().trim_start();
                return after.starts_with(')').then_some(shown);
            }
            '\\' => match chars.next()? {
                '\n' => {
                    let tail = chars.as_str().trim_start();
                    chars = tail.chars();
                }
                escaped => {
                    shown.push('\\');
                    shown.push(escaped);
                }
            },
            c => shown.push(c),
        }
    }
    None
}

/// Descriptions end with a full stop (`docs/ux-grammar.md`, "Interaction
/// grammar", rule 8): tooltips, the reasons something is disabled, and what
/// a command, section or menu item is for. Names have none, so text of one
/// or two words ("Menu", "Dismiss") is left alone. The text is read where
/// it's written as one literal: `on_hover_text`, `on_disabled_hover_text`,
/// and a plugin's `hint`, `description` or `disabled_hint` that returns one.
#[test]
fn descriptions_end_with_a_full_stop() {
    const CALLS: [&str; 2] = [".on_hover_text(", ".on_disabled_hover_text("];
    const RETURNS: [&str; 3] = [
        "fn hint(&self) -> Option<&str> {",
        "fn description(&self) -> Option<&str> {",
        "fn disabled_hint(&self) -> Option<&str> {",
    ];
    let mut bad = Vec::new();
    for (file, code) in code_under(&root().join("crates")) {
        let mut found = Vec::new();
        for call in CALLS {
            for (at, _) in code.match_indices(call) {
                found.push((at, literal_argument(&code[at + call.len()..])));
            }
        }
        for head in RETURNS {
            for (at, _) in code.match_indices(head) {
                let body = code[at + head.len()..].trim_start();
                found.push((at, body.strip_prefix("Some(").and_then(literal_argument)));
            }
        }
        for (at, text) in found {
            let Some(text) = text else { continue };
            let is_name = text.split_whitespace().count() <= 2;
            if !is_name && !text.ends_with(['.', '?', '!', ')', '…']) {
                let line = code[..at].lines().count();
                bad.push(format!("{}:{line}: {text}", file.display()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "descriptions without a full stop:\n{}",
        bad.join("\n")
    );
}
