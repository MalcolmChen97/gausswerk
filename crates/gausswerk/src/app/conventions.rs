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

/// The workspace's root folder.
fn root() -> PathBuf {
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    app.parent().and_then(Path::parent).unwrap().to_path_buf()
}

/// The Rust files under `dir`, recursively, in order.
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
    files.sort();
    files
}

/// Whether `file` holds tests only: a `tests.rs` or a file in a `tests`
/// folder (`#[cfg(test)] mod tests;` and the modules under it).
fn is_test_file(file: &Path) -> bool {
    file.file_name().is_some_and(|n| n == "tests.rs")
        || file.components().any(|c| c.as_os_str() == "tests")
}

/// `file`'s code, without its test module (which comes last, by
/// convention) and with its comment lines blanked, so a line's number in it
/// is its number in the file.
fn code(file: &Path) -> String {
    let text = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n");
    // Up to the test module written in the file. One declared there and
    // written in a file of its own (`mod tests;`) leaves the rest in.
    let inline = text.match_indices("#[cfg(test)]\nmod ").find(|&(at, _)| {
        let line = text[at..].lines().nth(1).unwrap_or("");
        line.trim_end().ends_with('{')
    });
    let code = &text[..inline.map_or(text.len(), |(at, _)| at)];
    code.lines()
        .map(|l| {
            if l.trim_start().starts_with("//") {
                ""
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The code gw-core's edits are defined in.
fn edit_code() -> String {
    let src = root().join("crates/gw-core/src");
    ["edit.rs", "edit/layer_change.rs"]
        .map(|f| code(&src.join(f)))
        .join("\n")
}

/// The code of the files under `dir` that aren't tests, each with its path.
fn code_under(dir: &Path) -> Vec<(PathBuf, String)> {
    let files = rust_files(dir).into_iter().filter(|f| !is_test_file(f));
    files.map(|f| (f.clone(), code(&f))).collect()
}

/// The workspace's crates: package name and folder.
fn crates() -> Vec<(String, PathBuf)> {
    let root = root();
    let mut crates = Vec::new();
    for parent in ["crates", "crates/plugins", "crates/ops"] {
        for entry in std::fs::read_dir(root.join(parent)).unwrap() {
            let dir = entry.unwrap().path();
            let Ok(manifest) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
                continue;
            };
            let name = manifest
                .lines()
                .find_map(|l| l.strip_prefix("name = \""))
                .and_then(|l| l.strip_suffix('"'))
                .unwrap()
                .to_owned();
            crates.push((name, dir));
        }
    }
    crates
}

/// A dependency a manifest names.
struct Dependency {
    name: String,
    /// Built into the crate: not a dev- or build-dependency.
    linked: bool,
}

/// The dependencies `manifest` names, in all its dependency tables.
fn dependencies(manifest: &Path) -> Vec<Dependency> {
    let text = std::fs::read_to_string(manifest).unwrap();
    let mut found = Vec::new();
    // `Some(linked)` inside a dependency table.
    let mut table = None;
    for line in text.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            let header = header.trim_end_matches(']');
            let linked =
                |t: &str| !t.ends_with("dev-dependencies") && !t.ends_with("build-dependencies");
            table = header.ends_with("dependencies").then(|| linked(header));
            // A table of its own: `[dependencies.name]`.
            if let Some((outer, name)) = header.rsplit_once('.')
                && outer.ends_with("dependencies")
            {
                let linked = linked(outer);
                found.push(Dependency {
                    name: name.to_owned(),
                    linked,
                });
            }
        } else if let Some(linked) = table
            && !line.starts_with('#')
            && let Some((name, _)) = line.split_once(['=', '.'])
            && !name.trim().is_empty()
        {
            let name = name.trim().to_owned();
            found.push(Dependency { name, linked });
        }
    }
    found
}

/// Whether `text` has `word` with no identifier character either side.
fn has_word(text: &str, word: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(ident)
            && !text[at + word.len()..].chars().next().is_some_and(ident)
    })
}

/// The names `code` reaches through the path `prefix` (`gw_core::`): from
/// `gw_core::a::f` and `gw_core::{b::G, c::{..}}`, `a`, `b` and `c`.
fn names_under(code: &str, prefix: &str) -> BTreeSet<String> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut names = BTreeSet::new();
    for (at, _) in code.match_indices(prefix) {
        let rest = &code[at + prefix.len()..];
        let Some(group) = rest.strip_prefix('{') else {
            names.insert(rest.chars().take_while(|&c| ident(c)).collect());
            continue;
        };
        // The group's items, each named by its first identifier.
        let (mut depth, mut item, mut first) = (0, String::new(), true);
        for c in group.chars() {
            match c {
                '}' if depth == 0 => break,
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 0 => first = true,
                c if depth == 0 && first && ident(c) => item.push(c),
                _ if !item.is_empty() => {
                    names.insert(std::mem::take(&mut item));
                    first = false;
                }
                _ => {}
            }
        }
        if !item.is_empty() {
            names.insert(item);
        }
    }
    names
}

/// The string literals in `code`, each with its line number. Escapes are
/// kept as written (`\"` stays two characters); a `'"'` isn't one.
fn string_literals(code: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let (mut line, mut chars) = (1, code.chars().peekable());
    // The literal being read, and the line it starts on.
    let mut literal: Option<(usize, String)> = None;
    let mut previous = '\0';
    while let Some(c) = chars.next() {
        match (&mut literal, c) {
            (Some((_, text)), '\\') => {
                text.push(c);
                if let Some(escaped) = chars.next() {
                    // A `\` at a line's end continues the literal.
                    line += usize::from(escaped == '\n');
                    text.push(escaped);
                }
            }
            (Some(_), '"') => found.push(literal.take().unwrap()),
            (Some((_, text)), c) => text.push(c),
            (None, '"') if previous == '\'' && chars.peek() == Some(&'\'') => {}
            (None, '"') => literal = Some((line, String::new())),
            (None, _) => {}
        }
        if c == '\n' {
            line += 1;
        }
        previous = c;
    }
    found
}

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
/// otherwise go without it. A crate is UI if it links egui or the plugin
/// API, which hands plugins egui's types.
#[test]
fn crates_without_ui_lint_nesting() {
    let is_ui = |dep: &Dependency| {
        dep.linked && (dep.name.contains("egui") || dep.name == "eframe")
            || dep.name.starts_with("gw-plugin")
    };
    let mut checked = 0;
    for (name, dir) in crates() {
        if dependencies(&dir.join("Cargo.toml")).iter().any(is_ui) {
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
const MAX_FILE_LINES: usize = 1300;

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

/// The app doesn't find plugins' tools, panels or menu items by name: a
/// third party's couldn't be offered that way, and a renamed one would
/// go missing without a word. So no string in its code (outside tests)
/// is one's name, or starts with one (a hover text "Frame Selection (F)"
/// would copy the item's name and its shortcut too); plugins say what they
/// want shown where, as [`gw_plugin_api::MenuAbout::selection_bar`] does.
#[test]
fn the_app_names_no_plugin_items() {
    let registry = super::plugins::registry();
    let mut names = BTreeSet::new();
    for plugin in registry.plugins() {
        names.extend(plugin.tools.into_iter().chain(plugin.panels));
        names.extend(plugin.menu_items);
    }
    // The app's own words that are items' names too.
    let own = [
        // The camera's projection, in the view bar's toggle.
        "Orthographic",
        // The light theme (`theme.rs`), and light as in an HDRI's, which
        // the layer's Light section shares a word with.
        "Light",
        // The environment map the app loads (File → Environment map…, its
        // file dialog), which the Scene's Environment section is about.
        "Environment",
    ];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // The app's own texts that start with one, each with why.
    let own_texts = [
        ("Copy version", "the About window's own button"),
        ("Copy messages", "Help → Messages' own button"),
        ("Right drag", "the mouse button, in the controls' help"),
        ("Right click", "the mouse button, in the controls' help"),
        (
            "Look speed",
            "the fly camera's mouse look, in the View menu",
        ),
        (
            "Look smoothing",
            "the fly camera's mouse look, in the View menu",
        ),
    ];
    let here = src.join("app").join("conventions.rs");
    let mut found = Vec::new();
    for (file, code) in code_under(&src).into_iter().filter(|(f, _)| *f != here) {
        for (line, text) in string_literals(&code) {
            let names_one = names.iter().filter(|n| !own.contains(n)).any(|name| {
                let rest = text.strip_prefix(*name);
                rest.is_some_and(|r| r.is_empty() || r.starts_with([' ', '(']))
            });
            if names_one && !own_texts.iter().any(|(t, _)| *t == text) {
                found.push(format!("{}:{line}: \"{text}\"", file.display()));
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
/// plugin doesn't link) may use: gw-render, for tests of what the app does
/// on the GPU for a plugin (Splats from Mesh bakes with views, and draws what
/// it trained), which the API only asks for; gw-session, to run a panel's,
/// tool's or menu item's code and see the edit it makes.
const TEST_ONLY: &[&str] = &["gw-render", "gw-session"];

/// The built-in plugins keep to the seams a third party's plugin has:
/// each depends on the plugin API (and, for files, gw-io, and for
/// algorithms others run too, crates in `crates/ops/`) but on no other
/// crate of the app and no other plugin, and the app reaches them only
/// through the registry, naming them nowhere: build.rs writes
/// [`super::plugins::registry`]'s list from the features on. Shared code goes in `gw-plugin-kit`
/// (its `widgets`, say) instead, which itself builds on the plugin API
/// alone, so it can't grow into a second API reaching into the app. The
/// ops crates are headless: on gw-core (and other ops crates) alone, gw-io
/// only for their examples. The session is on the API and gw-core alone:
/// without the window and the renderer, a test can edit with neither.
#[test]
fn builtin_plugins_keep_to_the_plugin_api() {
    let root = root();
    let plugin = ["gw-plugin-api", "gw-plugin-kit", "gw-io", "gw-op-*"];
    let op = ["gw-core", "gw-io", "gw-op-*"];
    let kit = ["gw-plugin-api", "gw-core", "gw-maths"];
    let session = ["gw-plugin-api", "gw-core"];
    let mut checked = BTreeMap::<&str, usize>::new();
    for (name, dir) in crates() {
        let (kind, allowed): (_, &[&str]) = if dir.parent() == Some(&root.join("crates/plugins")) {
            ("plugins", &plugin)
        } else if dir.parent() == Some(&root.join("crates/ops")) {
            ("ops", &op)
        } else if name == "gw-plugin-kit" {
            ("kit", &kit)
        } else if name == "gw-session" {
            ("session", &session)
        } else {
            continue;
        };
        *checked.entry(kind).or_default() += 1;
        // A trailing `*` takes any name it starts.
        let allows = |dep: &str| {
            allowed.iter().any(|a| match a.strip_suffix('*') {
                Some(prefix) => dep.starts_with(prefix),
                None => dep == *a,
            })
        };
        for dep in dependencies(&dir.join("Cargo.toml")) {
            let ours = dep.name.starts_with("gw-") || dep.name == "gausswerk";
            assert!(
                !ours || allows(&dep.name) || (!dep.linked && TEST_ONLY.contains(&&*dep.name)),
                "{name} depends on {}: it may use only {allowed:?}",
                dep.name
            );
        }
    }
    assert_eq!(
        checked.len(),
        4,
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
        "`SelectionKey::new`'s counter, so keys are unique across plugins",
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

/// A public module of gw-core (or gw-plugin-kit) that only one crate uses
/// belongs in that crate (AGENTS.md, "Architecture rules"): gw-core is the
/// data model and what several crates share, the kit what several plugins
/// do. One that no other crate uses needn't be public. Tests don't count
/// as users: a module the app's tests reach is still one plugin's.
#[test]
fn shared_modules_have_two_users() {
    // Modules one crate may use alone, each with why.
    let alone = [(
        "formats",
        "the app alone picks a file's format, but the formats plugin's and sandboxed \
         plugins' tests read files through that dispatch, which they can't reach in the app",
    )];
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

/// The types edits hold, each with how the WIT carries it or why it can't
/// ([`edits_hold_only_what_the_wit_can_carry`]).
const CARRIED: &[(&str, &str)] = &[
    (
        "Edit",
        "an `editing` function per kind, not a WIT variant, which can't grow",
    ),
    (
        "Splats",
        "the `splat-set` variant `change-states` and `select` take",
    ),
    (
        "Faces",
        "bits per placed primitive, as `surface-pick`'s faces will be named",
    ),
    (
        "FaceHits",
        "a list of (layer, node, primitive) with `list<u32>` bits",
    ),
    (
        "StateChange",
        "the `state-change` enum `change-states` takes",
    ),
    ("SelectionMode", "the `selection-mode` enum `select` takes"),
    (
        "NewLayer",
        "`splats` for splats, a `mesh-builder` for a mesh",
    ),
    (
        "SplatCloud",
        "the `splats` record of value lists `add-layer` takes",
    ),
    (
        "SplatValues",
        "the `splats` record `set-splats` takes, an empty list for what's kept",
    ),
    ("MeshScene", "the `mesh-builder` mesh formats build with"),
    ("LayerChange", "a function per part, as `set-layer-visible`"),
    ("Trs", "translation, rotation and scale as tuples of `f32`"),
    ("Mat4", "`list<f32>` of 16, as `commit-transform`'s delta"),
    (
        "ColorAdjust",
        "set by name, a part at a time (`sandboxed-plugin-gaps.md`)",
    ),
    ("ContactShadowSettings", "set by name, a part at a time"),
    (
        "Crop",
        "volumes whose shape is a name, or a `crop` resource",
    ),
    (
        "CaptureRef",
        "none: a capture is read from a dataset folder, which sandboxed plugins \
         can't read yet (`sandboxed-plugin-gaps.md`, \"Files\")",
    ),
    (
        "LostCapture",
        "none: only a project that didn't find its capture's folder has one",
    ),
    (
        "SceneMove",
        "rotation and translation as tuples of `f32`, scale as `f32`",
    ),
    ("UpAxis", "the direction it points in, a tuple of `f32`"),
    ("Paint", "a `paint` resource with a setter per field"),
    (
        "Measurement",
        "the `measurement` record (its kind by name), with `add-measurement` and its kin",
    ),
    (
        "CameraPath",
        "none yet: a record of its name, visibility and keys, with `add-path` and \
         its kin (`sandboxed-plugin-gaps.md`, output)",
    ),
    (
        "SavedView",
        "none yet: a record of its name, visibility, eye, target, field of view \
         and projection, with `add-view` and its kin (`sandboxed-plugin-gaps.md`, output)",
    ),
    (
        "LightingSettings",
        "set by name, a field at a time (`set-setting`)",
    ),
    (
        "HdrImage",
        "none yet: its name, size and `list<f32>` pixels, with `set-environment` \
         (`sandboxed-plugin-gaps.md`, lighting)",
    ),
    (
        "Arc",
        "what it shares, as that's carried: copied into the guest",
    ),
    (
        "FacePaint",
        "a (layer, node, primitive) with `list<f32>` weights and `list<u32>` bits",
    ),
    (
        "Lattice",
        "its box, resolution and points as tuples, `interpolation` by name",
    ),
    ("String", "`string`"),
    ("Vec", "`list`"),
    ("Option", "`option`"),
    ("bool", "`bool`"),
    ("u8", "`u8`"),
    ("u32", "`u32`"),
    ("usize", "`u32`"),
    ("f32", "`f32`"),
];

/// Every type an edit holds can cross to sandboxed plugins: each has a
/// counterpart in the WIT, or gets one with its kind's `editing` function,
/// or is listed with why it can't. A field of a type not listed fails this
/// until it is, so that compiled-in plugins get no kind of edit sandboxed ones can't.
#[test]
fn edits_hold_only_what_the_wit_can_carry() {
    let carried = CARRIED;
    let code = edit_code();
    let mut held = BTreeSet::new();
    for name in [
        "Edit",
        "Splats",
        "Faces",
        "StateChange",
        "NewLayer",
        "LayerChange",
    ] {
        let start = code
            .find(&format!("pub enum {name} {{"))
            .unwrap_or_else(|| panic!("gw-core's edits have no `pub enum {name}`"));
        let body = &code[start..];
        let body = &body[..body.find("\n}").unwrap()];
        for line in body.lines().skip(1) {
            // A field's type follows its colon; a tuple variant's are in
            // parentheses.
            let mut types = String::new();
            for part in line.split(':').skip(1) {
                types += part.split([',', '}']).next().unwrap();
                types.push(' ');
            }
            if let (Some(open), Some(close)) = (line.find('('), line.rfind(')')) {
                types += &line[open + 1..close];
            }
            held.extend(
                types
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .filter(|w| !w.is_empty())
                    .map(str::to_owned),
            );
        }
    }
    let unlisted: Vec<_> = held
        .iter()
        .filter(|t| !carried.iter().any(|(c, _)| c == *t))
        .collect();
    assert!(
        unlisted.is_empty(),
        "types edits hold without a WIT counterpart listed here (add one, \
         with how the WIT carries it or why it can't): {unlisted:?}"
    );
    let stale: Vec<_> = carried
        .iter()
        .filter(|(c, _)| !held.contains(*c))
        .map(|(c, _)| c)
        .collect();
    assert!(
        stale.is_empty(),
        "listed, but no edit holds them: {stale:?}"
    );
}

/// Every kind of edit, of a layer's parts and of new layer has the `editing`
/// function sandboxed plugins ask for it with, or is listed with what it
/// waits for, so that a kind
/// added to gw-core fails this until sandboxed plugins can make it too, or
/// it says why not.
#[test]
fn every_edit_has_its_wit_function() {
    const MESHES: &str = "plugins can't read the document's meshes yet";
    const VIEWS: &str = "plugins can't read the saved views and camera paths yet \
        (`sandboxed-plugin-gaps.md`, output)";
    const BY_NAME: &str = "settings set by name, a part at a time \
        (`sandboxed-plugin-gaps.md`, \"Settle the shape first\")";
    // A kind, and its `editing` function or what it waits for.
    type Kind = (&'static str, Result<&'static str, &'static str>);
    let kinds: [(&str, &[Kind]); 3] = [
        (
            "Edit",
            &[
                ("Select", Ok("select")),
                ("SelectFaces", Err(MESHES)),
                ("SetStates", Ok("change-states")),
                ("SetFaceStates", Err(MESHES)),
                ("SplitOffFaces", Err(MESHES)),
                ("SetSplats", Ok("set-splats")),
                (
                    "RewriteSplats",
                    Err(
                        "set-splats covers the selectable splats; no plugin has asked \
                     for hidden, locked and cropped ones yet",
                    ),
                ),
                ("MoveSelection", Ok("move-selection")),
                ("AddLayer", Ok("add-layer")),
                ("DuplicateLayer", Ok("duplicate-layer")),
                ("RemoveLayer", Ok("remove-layer")),
                ("MoveLayer", Ok("move-layer")),
                ("MergeLayer", Ok("merge-layer")),
                // Its parts' functions are below.
                ("ChangeLayer", Ok("set-layer-visible")),
                ("MoveScene", Ok("move-scene")),
                ("SetUnits", Ok("set-units")),
                ("SetUpAxis", Ok("set-up-axis")),
                ("AddMeasurement", Ok("add-measurement")),
                ("ChangeMeasurement", Ok("change-measurement")),
                ("RemoveMeasurement", Ok("remove-measurement")),
                ("AddView", Err(VIEWS)),
                ("ChangeView", Err(VIEWS)),
                ("RemoveView", Err(VIEWS)),
                ("AddPath", Err(VIEWS)),
                ("ChangePath", Err(VIEWS)),
                ("RemovePath", Err(VIEWS)),
                ("SetLighting", Ok("set-setting")),
                (
                    "SetEnvironment",
                    Err("plugins can't hand over an environment map's pixels yet \
                     (`sandboxed-plugin-gaps.md`, lighting)"),
                ),
                ("SetPluginData", Ok("set-plugin-data")),
                ("Paint", Ok("paint-splats")),
                ("PaintFaces", Err(MESHES)),
                ("MergeSplats", Ok("merge-splats")),
                ("Deform", Ok("deform")),
                ("ApplyCrop", Ok("apply-crop")),
                ("ReduceSh", Ok("reduce-sh")),
                ("Batch", Ok("open-step")),
            ],
        ),
        (
            "LayerChange",
            &[
                ("Name", Ok("set-layer-name")),
                ("Visible", Ok("set-layer-visible")),
                ("Transform", Ok("set-layer-transform")),
                ("Adjust", Err(BY_NAME)),
                ("ContactShadows", Err(BY_NAME)),
                ("Relit", Ok("set-layer-relit")),
                ("CapturedLight", Err(BY_NAME)),
                ("LightBaked", Err(BY_NAME)),
                ("Crop", Err(BY_NAME)),
                (
                    "Capture",
                    Err("plugins can't read a dataset folder yet \
                     (`sandboxed-plugin-gaps.md`, \"Files\")"),
                ),
                (
                    "LostCapture",
                    Err("only a project that didn't find its capture's folder has one"),
                ),
                ("NodeVisible", Err(MESHES)),
                ("NodeTransform", Err(MESHES)),
            ],
        ),
        (
            "NewLayer",
            &[("Splats", Ok("add-layer")), ("Mesh", Err(MESHES))],
        ),
    ];
    let code = edit_code();
    let wit =
        std::fs::read_to_string(root().join("crates/gw-plugin-wasm/wit/gausswerk.wit")).unwrap();
    // A selection is made through `selecting`, the rest through `editing`.
    let interface = |name: &str| {
        let start = wit
            .find(&format!("interface {name} {{"))
            .unwrap_or_else(|| panic!("a `{name}` interface"));
        let body = &wit[start..];
        &body[..body.find("\n}").unwrap()]
    };
    let (editing, selecting) = (interface("editing"), interface("selecting"));
    for (name, listed) in kinds {
        let start = code
            .find(&format!("pub enum {name} {{"))
            .unwrap_or_else(|| panic!("gw-core's edits have no `pub enum {name}`"));
        let body = &code[start..];
        let body = &body[..body.find("\n}").unwrap()];
        // The variants start their lines, one indent in.
        let variants: Vec<&str> = body
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|line| line.starts_with(|c: char| c.is_ascii_uppercase()))
            .map(|line| line.split(|c: char| !c.is_alphanumeric()).next().unwrap())
            .collect();
        let names: Vec<&str> = listed.iter().map(|(v, _)| *v).collect();
        assert_eq!(
            variants, names,
            "`{name}`'s kinds, in order, each with its `editing` function or what it waits for"
        );
        for (variant, function) in listed {
            if let Ok(function) = function {
                let declared = format!(" {function}: func(");
                assert!(
                    editing.contains(&declared) || selecting.contains(&declared),
                    "{name}::{variant}: neither `editing` nor `selecting` has `{function}`"
                );
            }
        }
    }
}

/// What the app lends the context it makes: why a `with_` isn't in the guide.
const LENDS: &str = "the app lends it to the context it makes";

/// The app's side of the types plugins see, each with why the guide leaves it
/// out ([`the_plugin_guide_covers_the_api`]).
const APPS: [(&str, &str, &str); 24] = [
    ("Registry", "formats", "the app lists the formats"),
    ("Registry", "mesh_formats", "the app lists the formats"),
    ("Registry", "project_formats", "the app lists the formats"),
    ("Registry", "plugins", "for the Plugins window"),
    ("Registry", "tools_mut", "the app runs the tools"),
    ("Registry", "panels_mut", "the app shows the panels"),
    ("Registry", "menu_items_mut", "the app runs the menu items"),
    (
        "Registry",
        "frame_hooks_mut",
        "the app runs the frame hooks",
    ),
    (
        "Registry",
        "save_settings",
        "the app saves plugins' settings",
    ),
    (
        "Registry",
        "load_settings",
        "the app loads plugins' settings",
    ),
    (
        "Registry",
        "load_last_plugin_settings",
        "the app loads a plugin's settings",
    ),
    (
        "Registry",
        "unregister",
        "the app takes out plugins the user removes",
    ),
    ("EditorContext", "with_tool_preview", LENDS),
    ("EditorContext", "with_lighting_preview", LENDS),
    ("EditorContext", "with_histograms", LENDS),
    ("EditorContext", "with_sh_usage", LENDS),
    ("EditorContext", "with_counts", LENDS),
    ("EditorContext", "with_splat_colors", LENDS),
    ("EditorContext", "with_pasted", LENDS),
    ("EditorContext", "with_active_tool", LENDS),
    ("EditorContext", "with_active_object", LENDS),
    ("EditorContext", "with_selection_color", LENDS),
    ("OverlayContext", "with_open", LENDS),
    ("OverlayContext", "with_selection_color", LENDS),
];

/// `docs/plugins.md` mentions (in code) every method of the traits plugins
/// implement and of the contexts they're handed, and every kind of the enums
/// they build or are handed (`ENUMS`), so a new one gets said what it's for
/// where plugin authors look. Rustdoc says the rest.
#[test]
fn the_plugin_guide_covers_the_api() {
    let root = root();
    let guide = std::fs::read_to_string(root.join("docs/plugins.md")).unwrap();
    // The guide's code: its code blocks and spans.
    let mut code_text = String::new();
    let mut fenced = false;
    for line in guide.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if fenced {
            code_text += line;
        } else {
            for span in line.split('`').skip(1).step_by(2) {
                code_text += span;
                code_text.push(' ');
            }
        }
        code_text.push('\n');
    }
    let contexts = ["EditorContext", "ToolContext", "OverlayContext", "Registry"];
    let ident = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    };
    let mut missing = Vec::new();
    for (_, code) in code_under(&root.join("crates/gw-plugin-api/src")) {
        // Inside a trait (`true`) or a context's `impl` (`false`).
        let mut inside: Option<(String, bool)> = None;
        for line in code.lines() {
            if line == "}" {
                inside = None;
            } else if let Some((ty, is_trait)) = &inside {
                let method = if *is_trait {
                    line.strip_prefix("    fn ")
                } else {
                    line.strip_prefix("    pub fn ")
                };
                let Some(method) = method.map(ident) else {
                    continue;
                };
                if !APPS.iter().any(|(t, m, _)| t == ty && *m == method)
                    && !has_word(&code_text, &method)
                {
                    missing.push(format!("{ty}::{method}"));
                }
            } else if let Some(rest) = line.strip_prefix("pub trait ") {
                if !line.ends_with("{}") {
                    inside = Some((ident(rest), true));
                }
            } else if let Some(rest) = line.strip_prefix("impl")
                && !line.contains(" for ")
            {
                // `impl<'a> EditorContext<'a> {`
                let rest = rest
                    .split_once("> ")
                    .filter(|_| rest.starts_with('<'))
                    .map_or(rest, |(_, r)| r);
                let ty = ident(rest.trim_start());
                if contexts.contains(&ty.as_str()) {
                    inside = Some((ty, false));
                }
            }
        }
    }
    // The enums whose kinds plugins choose among, each in its file. Left out:
    // `ToolAction`, which the contexts' methods make (checked above), and
    // enums of plain values (`StandardView`).
    const ENUMS: [(&str, &str); 9] = [
        ("crates/gw-core/src/edit.rs", "Edit"),
        ("crates/gw-plugin-api/src/tool.rs", "Role"),
        ("crates/gw-plugin-api/src/menu.rs", "Menu"),
        ("crates/gw-plugin-api/src/lib.rs", "AppEvent"),
        ("crates/gw-plugin-api/src/panel.rs", "PanelKind"),
        ("crates/gw-plugin-api/src/request.rs", "Request"),
        ("crates/gw-plugin-api/src/request.rs", "Answer"),
        ("crates/gw-plugin-api/src/context.rs", "Notice"),
        ("crates/gw-plugin-api/src/view.rs", "CameraMove"),
    ];
    for (file, name) in ENUMS {
        let text = code(&root.join(file));
        let head = format!("\npub enum {name} {{\n");
        let at = text
            .find(&head)
            .unwrap_or_else(|| panic!("no `pub enum {name}` in {file}"));
        let body = &text[at + head.len()..];
        let body = &body[..body.find("\n}").unwrap()];
        // Kinds start a line at the enum's indent; their fields are deeper.
        let kinds: Vec<_> = body
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
            .map(ident)
            .collect();
        assert!(kinds.len() > 1, "no kinds of {name} found in {file}");
        for kind in kinds {
            if !has_word(&code_text, &kind) {
                missing.push(format!("{name}::{kind}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "docs/plugins.md doesn't mention {missing:?}: say there what each is for (in code)"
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
