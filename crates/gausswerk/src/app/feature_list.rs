//! `docs/features.md`, the list of features for users, made from what the
//! built-in plugins say of themselves (each `about()`'s `help`, or its
//! `description`), so it can't fall behind them. `scripts/sync.sh` writes
//! it, and so does the test here that finds it stale. Also the ids
//! of the built-in tools, panels and menu items, which stay, and the app's
//! Cargo.toml's lines for the built-in plugins, made from their folders.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use eframe::egui::ModifierNames;
use gw_plugin_api::{AppliesTo, Menu, PanelKind, Registry, Role};
use gw_plugin_wasm::PluginHost;

use super::plugins::{Approvals, built_in_sandboxed, registry};
use super::sandboxed::SandboxedPlugins;

/// A tool, command, section or menu item, as the list shows it.
struct Feature {
    name: String,
    /// Its key; empty for none.
    keys: String,
    description: String,
    help: String,
    place: Place,
    /// Where it comes among the others of its place: tools before actions
    /// before panels, then by their `order` and name.
    order: (u8, i32),
}

/// The heading a feature is under.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// On the rails.
    Role(Role),
    /// In a menu only.
    Menu(Menu),
    /// A section of these objects.
    Section(AppliesTo),
    /// The outliner and the pages.
    Page,
}

/// Every built-in feature, in the order of its place.
fn features(registry: &mut Registry) -> Vec<Feature> {
    let mut found = Vec::new();
    for tool in registry.tools_mut() {
        let about = tool.about();
        found.push(Feature {
            name: about.name.into(),
            keys: about.shortcut.map_or("", |key| key.name()).into(),
            description: about.description.into(),
            help: about.help.into(),
            place: Place::Role(about.role),
            order: (0, about.order),
        });
    }
    for item in registry.menu_items_mut() {
        let about = item.about();
        found.push(Feature {
            name: about.name.into(),
            keys: super::menus::item_shortcut(item.as_ref())
                .map(|keys| {
                    if keys.modifiers.is_none() {
                        // `+` rather than `Plus`.
                        keys.logical_key.symbol_or_name().to_owned()
                    } else {
                        keys.format(&ModifierNames::NAMES, false)
                    }
                })
                .unwrap_or_default(),
            description: about.description.into(),
            help: about.help.into(),
            place: about.role.map_or(Place::Menu(about.menu), Place::Role),
            order: (1, about.order),
        });
    }
    for panel in registry.panels_mut() {
        let about = panel.about();
        found.push(Feature {
            name: about.name.into(),
            keys: String::new(),
            description: about.description.into(),
            help: about.help.into(),
            place: match about.kind {
                PanelKind::Command(role) => Place::Role(role),
                PanelKind::Section(section) => Place::Section(section.applies_to),
                PanelKind::Page | PanelKind::Outliner => Place::Page,
            },
            order: (2, about.order),
        });
    }
    found.sort_by(|a, b| (a.order, &a.name).cmp(&(b.order, &b.name)));
    found
}

/// The built-in plugins' registry, those that run sandboxed included, and
/// what keeps the latter running.
fn built_in() -> (Registry, SandboxedPlugins) {
    let mut registry = registry();
    let host = PluginHost::new(Default::default()).expect("the sandbox starts");
    let sandboxed = SandboxedPlugins::load(
        host,
        &built_in_sandboxed(),
        None,
        &mut registry,
        &mut Approvals::default(),
    );
    (registry, sandboxed)
}

/// `text` in a table's cell.
fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}

/// Adds the table of the features `of` picks under `heading`, if any, with
/// a column of keys if some have one.
fn table(out: &mut String, heading: &str, features: &[Feature], of: impl Fn(Place) -> bool) {
    let rows: Vec<&Feature> = features.iter().filter(|f| of(f.place)).collect();
    if rows.is_empty() {
        return;
    }
    let keyed = rows.iter().any(|f| !f.keys.is_empty());
    let columns = if keyed {
        "| | Key | |\n|---|---|---|"
    } else {
        "| | |\n|---|---|"
    };
    write!(out, "\n{heading}\n\n{columns}\n").unwrap();
    for f in rows {
        let help = if f.help.is_empty() {
            &f.description
        } else {
            &f.help
        };
        write!(out, "| **{}** |", cell(&f.name)).unwrap();
        if keyed {
            write!(out, " {} |", cell(&f.keys)).unwrap();
        }
        writeln!(out, " {} |", cell(help)).unwrap();
    }
}

/// Adds the table of file formats: each kind's name, extensions, and
/// whether the app opens and saves it.
fn formats(out: &mut String, registry: &Registry) {
    out.push_str("\n## File formats\n\n| | Files | Opens | Saves |\n|---|---|:-:|:-:|\n");
    let mut row = |kind: &str, name: &str, extensions: &[&str], reads: bool, writes: bool| {
        let files: Vec<String> = extensions.iter().map(|e| format!("`.{e}`")).collect();
        let tick = |on: bool| if on { "✓" } else { "" };
        let (name, files) = (cell(name), files.join(", "));
        writeln!(
            out,
            "| **{kind}:** {name} | {files} | {} | {} |",
            tick(reads),
            tick(writes)
        )
        .unwrap();
    };
    for f in registry.formats() {
        row(
            "Splats",
            f.name(),
            f.extensions(),
            f.can_read(),
            f.can_write(),
        );
    }
    for f in registry.mesh_formats() {
        row(
            "Meshes",
            f.name(),
            f.extensions(),
            f.can_read(),
            f.can_write(),
        );
    }
    for f in registry.project_formats() {
        row(
            "Scene",
            f.name(),
            f.extensions(),
            f.can_read(),
            f.can_write(),
        );
    }
}

/// The page.
fn page(registry: &mut Registry) -> String {
    let features = features(registry);
    let mut out = String::from(
        "<!-- Made by scripts/sync.sh from what the plugins say of themselves (the `help` or
`description` of their `about()`): change it there. -->

# Features

What each tool and command is for. In the app, press **Ctrl+K** to find any of them by name,
or open Help → Controls for every shortcut.
",
    );
    for role in Role::ALL {
        let heading = format!("## {}", role.label());
        table(&mut out, &heading, &features, |p| p == Place::Role(role));
    }
    out.push_str("\n## In the menus\n");
    for (heading, menu) in [
        ("### File", Menu::File),
        ("### Edit", Menu::Edit),
        ("### View", Menu::View),
    ] {
        table(&mut out, heading, &features, |p| p == Place::Menu(menu));
    }
    out.push_str(
        "\n## Panels\n\nThe column on the right lists the scene, and shows the settings of what you \
         pick in it.\n",
    );
    table(&mut out, "### The list", &features, |p| p == Place::Page);
    let scene = |p| matches!(p, Place::Section(to) if to.contains(AppliesTo::SCENE));
    table(&mut out, "### Settings of the scene", &features, scene);
    table(
        &mut out,
        "### Settings of layers and other objects",
        &features,
        |p| matches!(p, Place::Section(_)) && !scene(p),
    );
    out.push_str("\n## Moving around\n\n| | |\n|---|---|\n");
    for (gesture, does) in super::toolbar::CAMERA_CONTROLS {
        writeln!(out, "| **{}** | {} |", cell(gesture), cell(does)).unwrap();
    }
    formats(&mut out, registry);
    out.push_str(
        "\n## Command line\n\n`gwcli` inspects, converts and batch-processes splat files without a \
         window: `gwcli --help` lists what it does.\n",
    );
    out
}

/// Checks that `file` (from the repository's root) holds `made`, line endings
/// aside, and writes it if not. It fails then, so a stale file doesn't get past
/// CI, but only once: running the tests again passes. `scripts/sync.sh` runs the
/// tests here with `GW_SYNC=1`, which writes without failing.
fn keep(file: &str, made: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(file);
    let kept = std::fs::read_to_string(&path).unwrap_or_default();
    if kept.replace('\r', "") == made {
        return;
    }
    std::fs::write(&path, made).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
    assert!(
        std::env::var_os("GW_SYNC").is_some(),
        "{file} was out of date and has been remade: commit it with your change (on CI: run \
         scripts/sync.sh and commit what it changes)"
    );
}

#[test]
fn features_md_is_made_from_the_plugins() {
    let (mut registry, _sandboxed) = built_in();
    keep("docs/features.md", &page(&mut registry));
}

/// The built-in tools', panels' and menu items' ids stay: settings and recent
/// commands are saved under them, and plugins name them (the sandboxed plugins' SDK
/// makes its `names::tool` from the file). `built_in_ids.txt` keeps them;
/// `scripts/sync.sh` adds new ones to it but takes none out, so an id changed by
/// mistake fails here rather than being written over.
#[test]
fn built_in_ids_stay() {
    const FILE: &str = "crates/gausswerk/built_in_ids.txt";
    let (mut registry, _sandboxed) = built_in();
    let (tools, panels, items) = (
        registry.tools_mut().len(),
        registry.panels_mut().len(),
        registry.menu_items_mut().len(),
    );
    let ids: BTreeSet<String> = (0..tools)
        .map(|i| format!("tool {}", registry.tool_id(i)))
        .chain((0..panels).map(|i| format!("panel {}", registry.panel_id(i))))
        .chain((0..items).map(|i| format!("menu-item {}", registry.menu_item_id(i))))
        .collect();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("built_in_ids.txt");
    let kept = std::fs::read_to_string(path).unwrap_or_default();
    let kept: BTreeSet<String> = kept.lines().map(str::to_owned).collect();
    let gone: Vec<_> = kept.difference(&ids).collect();
    assert!(
        gone.is_empty(),
        "no built-in item has these ids any more: {gone:#?}\nGive a renamed item its id back \
         (its name is free to change). If it was removed on purpose, take its line out of {FILE}."
    );
    let all: String = ids.iter().map(|id| format!("{id}\n")).collect();
    keep(FILE, &all);
}

/// `text` with its lines that `listed` picks, which are together, replaced by
/// `lines`: kept as they are where one starts as a new one does, up to its `=`.
fn relisted(text: &str, listed: impl Fn(&str) -> bool, lines: Vec<String>) -> String {
    let key = |line: &str| line.split('=').next().unwrap_or("").trim().to_owned();
    let old: Vec<&str> = text.lines().filter(|l| listed(l)).collect();
    let at = (text.lines().position(&listed)).expect("a plugin to list the others beside");
    let mut out: Vec<String> = text
        .lines()
        .filter(|l| !listed(l))
        .map(str::to_owned)
        .collect();
    let new = lines.into_iter().map(|line| {
        let kept = old.iter().find(|l| key(l) == key(&line));
        kept.map_or(line, |l| l.to_string())
    });
    out.splice(at..at, new);
    out.join("\n") + "\n"
}

/// Each built-in plugin is a feature of the app, `gw-plugin-<name>`, on
/// in the default `builtin-plugins`, which build.rs registers: a plugin
/// crate (`crates/plugins/<name>`) as an optional dependency, a sandboxed
/// plugin built into the app (a `plugins/<name>` whose Cargo.toml says
/// `built-in = true`) as a feature turning on the sandbox. The app's
/// Cargo.toml has these lines made from the folders.
#[test]
fn every_built_in_plugin_is_a_feature() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // The folders in `dir` whose Cargo.toml has the line `has` makes of their name.
    let folders = |dir: &str, has: &dyn Fn(&str) -> String| -> (BTreeSet<String>, Vec<String>) {
        let (mut with, mut without) = (BTreeSet::new(), Vec::new());
        for entry in std::fs::read_dir(root.join(dir)).expect(dir) {
            let path = entry.expect("a folder's entry").path();
            let Ok(manifest) = std::fs::read_to_string(path.join("Cargo.toml")) else {
                continue;
            };
            let name = path.file_name().and_then(|n| n.to_str()).expect("a name");
            let line = has(name);
            if manifest.lines().any(|l| l.trim() == line) {
                with.insert(name.to_owned());
            } else {
                without.push(name.to_owned());
            }
        }
        (with, without)
    };
    let (crates, misnamed) = folders("crates/plugins", &|name| {
        format!("name = \"gw-plugin-{name}\"")
    });
    assert!(
        misnamed.is_empty(),
        "crates/plugins/<name> is named gw-plugin-<name>: its feature, which build.rs registers \
         by that prefix: {misnamed:?}"
    );
    let (guests, _) = folders("plugins", &|_| "built-in = true".into());
    for name in &guests {
        // The app embeds it, so it wouldn't compile with the feature alone.
        let component = root.join(format!("crates/gausswerk/plugins/{name}.wasm"));
        assert!(
            component.exists(),
            "plugins/{name} isn't built into the app yet: run scripts/sync.sh"
        );
    }

    const FILE: &str = "crates/gausswerk/Cargo.toml";
    let manifest = std::fs::read_to_string(root.join(FILE)).expect("the app's Cargo.toml");
    let features = (crates.union(&guests))
        .map(|name| format!("    \"gw-plugin-{name}\","))
        .collect();
    let made = relisted(
        &manifest,
        |l| l.starts_with("    \"gw-plugin-") && l.ends_with("\","),
        features,
    );
    let sandboxed = (guests.iter())
        .map(|name| format!("gw-plugin-{name} = [\"wasm-plugins\"]"))
        .collect();
    let made = relisted(
        &made,
        |l| l.starts_with("gw-plugin-") && l.ends_with("= [\"wasm-plugins\"]"),
        sandboxed,
    );
    let dependencies = (crates.iter())
        .map(|name| {
            format!("gw-plugin-{name} = {{ path = \"../plugins/{name}\", optional = true }}")
        })
        .collect();
    let made = relisted(
        &made,
        |l| l.starts_with("gw-plugin-") && l.contains("path = \"../plugins/"),
        dependencies,
    );
    keep(FILE, &made);
}

/// Every built-in tool, panel and menu item says what it does, in a
/// tooltip, and its longer help, if any, says more.
#[test]
fn every_built_in_feature_says_what_it_does() {
    let (mut registry, _sandboxed) = built_in();
    let features = features(&mut registry);
    assert!(features.len() > 60, "only {} features", features.len());
    for f in &features {
        assert!(
            f.description.ends_with('.'),
            "{} needs a description, a sentence with its full stop: {:?}",
            f.name,
            f.description
        );
        assert!(
            f.help.is_empty() || (f.help.ends_with('.') && f.help != f.description),
            "{}'s help is sentences that say more than its description, or left out: {:?}",
            f.name,
            f.help
        );
    }
}
