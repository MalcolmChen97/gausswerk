//! What of the contract the guests under test call.

use wit_parser::{Resolve, WorldId, WorldItem};

use super::*;

/// The functions of the contract's interfaces that `world` imports.
fn imported(resolve: &Resolve, world: WorldId) -> BTreeSet<String> {
    let mut functions = BTreeSet::new();
    for (key, item) in &resolve.worlds[world].imports {
        let WorldItem::Interface { id, .. } = item else {
            continue;
        };
        let interface = resolve.name_world_key(key);
        let Some((interface, _)) = interface
            .strip_prefix("gausswerk:plugin/")
            .and_then(|name| name.split_once('@'))
        else {
            continue;
        };
        let names = resolve.interfaces[*id].functions.keys();
        functions.extend(names.map(|name| format!("{interface}: {name}")));
    }
    functions
}

/// The functions the component at `path` calls: one imports no others.
fn called(path: &Path) -> BTreeSet<String> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    match wit_component::decode(&bytes).unwrap() {
        wit_component::DecodedWasm::Component(resolve, world) => imported(&resolve, world),
        wit_component::DecodedWasm::WitPackage(..) => panic!("{} is a component", path.display()),
    }
}

/// Every function of the contract is called by a plugin the tests run: the
/// example, the tests' own, or one built into the app. Once released a function can't be
/// changed, so none should be before a plugin has tried it.
#[test]
fn every_function_of_the_contract_is_called() {
    let (Some(example), Some(tests)) = (component(), tests_component()) else {
        return;
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut resolve = Resolve::default();
    let package = resolve.push_file(dir.join("wit/gausswerk.wit")).unwrap();
    let full = resolve.packages[package].worlds["full-plugin"];
    let offered = imported(&resolve, full);
    assert!(!offered.is_empty());

    let mut tried = called(example);
    tried.append(&mut called(tests));
    for entry in std::fs::read_dir(dir.join("../gausswerk/plugins")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "wasm") {
            tried.append(&mut called(&path));
        }
    }
    let untried: Vec<_> = offered.difference(&tried).collect();
    assert!(
        untried.is_empty(),
        "no plugin the tests run calls {untried:#?}: call them in plugins/wasm-example, or \
         in plugins/wasm-tests if no plugin author would want to see it, with a test of what the \
         host makes of it"
    );
}
