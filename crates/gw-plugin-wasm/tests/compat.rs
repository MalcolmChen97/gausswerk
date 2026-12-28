//! The contract's versions. Each release of `wit/gausswerk.wit` is kept in
//! `wit-released/<version>.wit`; these tests check that a guest built for
//! any of them, in the current minor version, still fits the current file
//! (and so loads in the current host), and that the file's version goes up
//! whenever it changes.
//!
//! What "fits" means is wasmparser's own type check, the one wasmtime links
//! components by (`wit_component::semver_check`): a component of an old
//! world's shape must be usable where the new world is expected. Its
//! imports must all be in the new world, with the same types (new
//! functions in an imported interface are fine), and it must have every
//! export the new world asks for, with the same types. That catches a
//! function added to an exported interface, a case added to a variant and
//! a field added to a record. The host looks for each exported interface
//! on its own, so a new one isn't asked of old guests: only those the old
//! world has are checked.
//!
//! While the current version is unreleased, the file changes in place, and
//! `cargo xtask sync` remakes its copies and the guests built for it (the Go
//! and TypeScript ones only when a change breaks them, and for the release).
//!
//! After a release, if the file or `wit/names.txt` (the names of the sets it
//! names by strings) changed: bump its version (patch for an additive
//! change, minor for a breaking one) and run `cargo xtask sync`: it copies the file to
//! `wit-released/<version>.wit` and the names to
//! `wit-released/names-<version>.txt` (`src/names.rs` checks they only
//! grow), and keeps the example and the minimal guest built for it as
//! `tests/fixtures/*-<version>.wasm`. The Go and
//! TypeScript guests (`go run ./cmd/build` in `plugins/wasm-go`,
//! `npm run build` in `plugins/wasm-js`) are kept as `go-<version>.wasm` and `js-<version>.wasm`
//! only when they start using a newer contract, the first time by hand: their
//! builds are big, and CI installs neither's tools.
//! `plugins/sdk`'s version follows the file's. A minor bump refuses every
//! older guest, so the file is shaped never to need one (its header's
//! rules). If one comes anyway, the host keeps the previous minor version
//! loading for a stated time (one app release, say, written in
//! `docs/plugins.md`'s Versions): a second set of bindings, glue from each
//! changed interface to the current code, and that version's fixtures here.
//! The component model treats 0.x minor and 1.x major versions alike, so a
//! 1.0 is only a signal to authors: the host can link the same code under
//! both names.

use std::path::{Path, PathBuf};

use gw_plugin_wasm::{PluginHost, WIT_VERSION};
use wit_parser::{PackageId, Resolve, World, WorldKey};

fn dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn current() -> PathBuf {
    dir().join("wit/gausswerk.wit")
}

/// A version as numbers, for comparing.
fn parse(version: &str) -> (u32, u32, u32) {
    let numbers: Vec<u32> = version
        .split('.')
        .map(|n| n.parse().expect("a version's parts are numbers"))
        .collect();
    let [major, minor, patch] = numbers[..] else {
        panic!("not a version: {version}");
    };
    (major, minor, patch)
}

/// The released copies, oldest first, with their versions.
fn released() -> Vec<((u32, u32, u32), PathBuf)> {
    let mut found: Vec<_> = std::fs::read_dir(dir().join("wit-released"))
        .expect("wit-released/ is there")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "wit"))
        .map(|p| (parse(p.file_stem().unwrap().to_str().unwrap()), p))
        .collect();
    found.sort();
    found
}

/// The version in a WIT file's `package` line.
fn version_in(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("package gausswerk:plugin@"))
        .expect("a package line");
    line.trim_end_matches(';').to_owned()
}

/// The text of a WIT file, without its comments and blank lines: what
/// guests' bindings are made from.
fn contract(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap();
    text.lines()
        .map(|l| l.split("//").next().unwrap().trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

#[test]
fn the_version_goes_up_whenever_the_contract_changes() {
    let current_version = version_in(&current());
    assert_eq!(
        current_version, WIT_VERSION,
        "the host's WIT_VERSION is the file's"
    );
    let released = released();
    for (version, path) in &released {
        let (a, b, c) = version;
        assert_eq!(
            version_in(path),
            format!("{a}.{b}.{c}"),
            "{} is the version it's named after",
            path.display()
        );
    }
    let (latest, path) = released.last().expect("at least one release");
    let current_version = parse(&current_version);
    assert!(current_version >= *latest, "the version doesn't go down");
    if current_version == *latest {
        assert_eq!(
            contract(&current()),
            contract(path),
            "wit/gausswerk.wit changed since {}: bump its version (the patch for an \
             additive change, the minor for a breaking one)",
            path.display()
        );
    }
}

/// The name a world gives an import or export, without the package's
/// version: `gausswerk:plugin/panels`.
fn key_name(resolve: &Resolve, key: &WorldKey) -> String {
    let name = resolve.name_world_key(key);
    name.split('@').next().unwrap().to_owned()
}

/// `world` of package `package`.
fn world(resolve: &Resolve, package: PackageId, name: &str) -> Option<wit_parser::WorldId> {
    resolve.packages[package].worlds.get(name).copied()
}

#[test]
fn guests_built_for_every_release_fit_the_current_contract() {
    let (major, minor, _) = parse(WIT_VERSION);
    let mut checked = 0;
    for ((a, b, c), path) in released() {
        if (a, b) != (major, minor) {
            // An older minor version: its guests are refused, on purpose.
            continue;
        }
        let mut resolve = Resolve::default();
        // Under a version of its own: the current file may have the same
        // one, and a `Resolve` can't hold a package twice. (The check
        // ignores versions.)
        let text = std::fs::read_to_string(&path).unwrap();
        let package = format!("package gausswerk:plugin@{a}.{b}.{c};");
        assert!(text.contains(&package), "{} has {package}", path.display());
        let text = text.replacen(
            &package,
            &format!("package gausswerk:plugin@{a}.{b}.{c}-released;"),
            1,
        );
        let old = resolve.push_str(&path, &text).unwrap();
        let new = resolve.push_file(current()).unwrap();
        let old_worlds: Vec<(String, _)> = resolve.packages[old]
            .worlds
            .iter()
            .map(|(name, &id)| (name.clone(), id))
            .collect();
        for (name, old_world) in old_worlds {
            let new_world = world(&resolve, new, &name)
                .unwrap_or_else(|| panic!("world {name} of {} is gone", path.display()));
            // The new world, asking only for the exports the old one has.
            let old_exports: Vec<String> = resolve.worlds[old_world]
                .exports
                .keys()
                .map(|k| key_name(&resolve, k))
                .collect();
            let mut asked: World = resolve.worlds[new_world].clone();
            asked
                .exports
                .retain(|k, _| old_exports.contains(&key_name(&resolve, k)));
            let asked = resolve.worlds.alloc(asked);
            if let Err(e) = wit_component::semver_check(resolve.clone(), old_world, asked) {
                panic!(
                    "a guest built for world {name} of {} doesn't fit the current \
                     contract: {e:#}",
                    path.display()
                );
            }
            checked += 1;
        }
    }
    assert!(checked > 0, "no release of {major}.{minor} was checked");
}

/// The fixtures are the guests as built for a release: each loads, and
/// finds in the current host what it exports.
#[test]
fn guests_built_for_every_release_still_load() {
    let (major, minor, _) = parse(WIT_VERSION);
    let host = PluginHost::new(Default::default()).unwrap();
    let mut loaded = 0;
    for entry in std::fs::read_dir(dir().join("tests/fixtures")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let Some((guest, version)) = name.rsplit_once('-') else {
            continue;
        };
        let (a, b, _) = parse(version);
        let result = host.load(&path);
        if (a, b) != (major, minor) {
            let Err(e) = result else {
                panic!("{name} loads, but it was built for another minor version");
            };
            let message = format!("{e:#}");
            assert!(
                message.contains(&format!(
                    "built for version {version} of the plugin contract"
                )),
                "{name}: {message}"
            );
            continue;
        }
        let plugin = result.unwrap_or_else(|e| panic!("{name} loads: {e:#}"));
        match guest {
            // Everything the example adds, each through its own export.
            "example" => {
                use gw_plugin_api::{Plugin, Registry};
                assert!(plugin.panels().count() > 0, "{name}: panels");
                let mut registry = Registry::default();
                plugin.register(&mut registry);
                assert!(!registry.menu_items_mut().is_empty(), "{name}: menu items");
                assert!(!registry.tools_mut().is_empty(), "{name}: tools");
                // Not on wcmp (the web) yet, which can't run them.
                if !cfg!(wcmp) {
                    assert!(!registry.formats().is_empty(), "{name}: splat formats");
                    assert!(!registry.mesh_formats().is_empty(), "{name}: mesh formats");
                }
            }
            // Only menus.
            "minimal" => assert_eq!(plugin.panels().count(), 0, "{name}"),
            // A menu item and a panel each, in Go and TypeScript (see `tests/languages.rs`).
            "go" | "js" => assert_eq!(plugin.panels().count(), 1, "{name}"),
            _ => panic!("a fixture of no known guest: {name}"),
        }
        loaded += 1;
    }
    assert!(
        loaded >= 2,
        "the example and the minimal guest of {major}.{minor}"
    );
}

/// Every interface the `full-plugin` world imports has its right decided
/// in `rights.rs` (`INTERFACES`), so one added to the contract fails here
/// until it has a right, or a reason for none.
#[test]
fn every_interface_plugins_import_has_its_right_decided() {
    let mut resolve = Resolve::default();
    let package = resolve.push_file(current()).unwrap();
    let world = world(&resolve, package, "full-plugin").expect("the full-plugin world");
    let imports: Vec<String> = resolve.worlds[world]
        .imports
        .keys()
        .map(|key| key_name(&resolve, key))
        .collect();
    assert!(imports.iter().any(|name| name.ends_with("/editing")));
    for name in imports {
        let interface = name.strip_prefix("gausswerk:plugin/").unwrap_or(&name);
        assert!(
            gw_plugin_wasm::INTERFACES.contains(&interface),
            "{interface} isn't in rights.rs's INTERFACES: decide its right in \
             `Right::of_function`, then list it"
        );
    }
}
