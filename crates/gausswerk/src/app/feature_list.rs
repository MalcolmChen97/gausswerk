//! `docs/features.md`, the list of features for users, made from what the
//! built-in plugins say of themselves (each `about()`'s `help`, or its
//! `description`), so it can't fall behind them. `scripts/sync.sh` writes
//! it, by the test here that otherwise fails while it's stale. Also the
//! built-in tools' ids, for the sandboxed plugins' contract to name
//! (`wit/names.txt`), made here as gw-plugin-wasm doesn't know the plugins.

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

/// Checks that `file` (from the repository's root) holds `made`, or with
/// `GW_SYNC=1`, as `scripts/sync.sh` runs the tests here, writes it.
fn keep(file: &str, made: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(file);
    if std::env::var_os("GW_SYNC").is_some() {
        std::fs::write(&path, made).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
        return;
    }
    let kept = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        kept.replace('\r', "") == made,
        "{file} isn't what the plugins say of themselves: run scripts/sync.sh"
    );
}

#[test]
fn features_md_is_made_from_the_plugins() {
    let (mut registry, _sandboxed) = built_in();
    keep("docs/features.md", &page(&mut registry));
}

#[test]
fn the_built_in_tools_are_listed_for_the_contract() {
    let (mut registry, _sandboxed) = built_in();
    let tools = 0..registry.tools_mut().len();
    let mut ids: Vec<String> = tools.map(|i| registry.tool_id(i) + "\n").collect();
    ids.sort_unstable();
    keep(
        "crates/gw-plugin-wasm/src/built_in_tools.txt",
        &ids.concat(),
    );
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
