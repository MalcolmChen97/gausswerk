//! The names of the sets the contract names by strings (menus, roles,
//! icons, keys, commands, ...), as `wit/names.txt` lists them: what each
//! module's tests check its sets against, and the checks that a set only
//! grows within a minor version.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::WIT_VERSION;

const NAMES: &str = include_str!("../wit/names.txt");

/// A names file's sets: each one's names in order, with the identifier
/// given after a name that isn't one.
type Sets<'a> = BTreeMap<&'a str, Vec<(&'a str, Option<&'a str>)>>;

/// The sets in `text`, a names file.
fn sets(text: &str) -> Sets<'_> {
    let mut sets = Sets::new();
    let mut current = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // A heading's name is a word, which tells it from key `[`.
        let heading = line
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .map(|(set, _)| set)
            .filter(|set| {
                !set.is_empty() && set.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            });
        if let Some(set) = heading {
            assert!(sets.insert(set, Vec::new()).is_none(), "set {set} twice");
            current = Some(set);
            continue;
        }
        let set = current.unwrap_or_else(|| panic!("{line:?} before a set"));
        let (name, alias) = line
            .split_once(' ')
            .map_or((line, None), |(name, alias)| (name, Some(alias.trim())));
        sets.get_mut(set).unwrap().push((name, alias));
    }
    sets
}

/// The names of set `set` in `wit/names.txt`.
pub(crate) fn set(set: &str) -> BTreeSet<&'static str> {
    sets(NAMES)
        .remove(set)
        .unwrap_or_else(|| panic!("no set {set} in wit/names.txt"))
        .into_iter()
        .map(|(name, _)| name)
        .collect()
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

/// The released copies of the names file in the current minor version,
/// oldest first, with their versions and texts.
fn released() -> Vec<((u32, u32, u32), String)> {
    let (major, minor, _) = parse(WIT_VERSION);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("wit-released");
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .expect("wit-released/ is there")
        .map(|e| e.unwrap().path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            let version = parse(name.strip_prefix("names-")?.strip_suffix(".txt")?);
            Some((version, std::fs::read_to_string(&path).unwrap()))
        })
        .filter(|((a, b, _), _)| (*a, *b) == (major, minor))
        .collect();
    found.sort();
    found
}

/// The identifier bindings make of a name: upper case, `_` for what
/// isn't a letter or digit. None for a name that doesn't start with a
/// letter or has more than letters, digits, `-`, `.` and `/` (a key such
/// as `[` or `0`): the file gives those one.
fn identifier(name: &str) -> Option<String> {
    let starts = name.starts_with(|c: char| c.is_ascii_lowercase());
    let fits = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '/'));
    (starts && fits).then(|| {
        name.chars()
            .map(|c| match c.is_ascii_alphanumeric() {
                true => c.to_ascii_uppercase(),
                false => '_',
            })
            .collect()
    })
}

#[test]
fn every_name_makes_an_identifier_of_its_own() {
    for (set, names) in sets(NAMES) {
        assert!(!names.is_empty(), "set {set} is empty");
        let mut made = BTreeSet::new();
        for (name, alias) in names {
            let id = match alias {
                // Given only where the name makes none, in kebab case.
                Some(alias) => {
                    assert_eq!(identifier(name), None, "{set}: {name} needs no {alias}");
                    identifier(alias).filter(|_| !alias.contains(['.', '/']))
                }
                None => identifier(name),
            };
            let id = id.unwrap_or_else(|| panic!("{set}: {name} makes no identifier"));
            assert!(made.insert(id.clone()), "{set}: {id} twice");
        }
    }
}

#[test]
fn every_released_name_is_still_there() {
    let current = sets(NAMES);
    let released = released();
    assert!(
        !released.is_empty(),
        "no names file released for {WIT_VERSION}"
    );
    for ((a, b, c), text) in &released {
        for (set, names) in sets(text) {
            let now = current
                .get(set)
                .unwrap_or_else(|| panic!("set {set} of {a}.{b}.{c} is gone"));
            for (name, alias) in names {
                assert!(
                    now.contains(&(name, alias)),
                    "{set} {name:?} of {a}.{b}.{c} is gone: within a minor version a set \
                     only grows"
                );
            }
        }
    }
}

#[test]
fn the_version_goes_up_whenever_a_name_comes() {
    let released = released();
    let (latest, text) = released.last().expect("a released names file");
    if parse(WIT_VERSION) == *latest {
        let (now, then) = (sets(NAMES), sets(text));
        let changed: BTreeSet<&str> = now
            .keys()
            .chain(then.keys())
            .filter(|set| now.get(*set) != then.get(*set))
            .copied()
            .collect();
        assert!(
            changed.is_empty(),
            "wit/names.txt changed since {WIT_VERSION} (sets {changed:?}): bump the contract's \
             patch version"
        );
    }
}
