//! The docs' crate diagrams are true to the crates' manifests.

use std::collections::{BTreeMap, BTreeSet};

use super::{crates, dependencies, root};

/// The docs with a diagram of the crates, each with whether it shows them
/// all.
const DIAGRAMS: &[(&str, bool)] = &[("docs/architecture.md", true), ("README.md", false)];

/// Crates that a diagram of them all leaves out, each with why.
const UNDRAWN: &[(&str, &str)] = &[("gw-plugin-example", "a sample, which no crate builds on")];

/// Pairs of names, the first depending on the second.
type Arrows = BTreeSet<(String, String)>;

/// The names in `doc`'s crate diagram (the first line of each box:
/// `gw-core`, `plugins/*`) and its arrows. Reads the little Mermaid the
/// diagrams use: a box a line (`id["name<br>what it is"]`), and arrows
/// from one box to one or more (`a --> b & c`).
fn diagram(doc: &str) -> (BTreeSet<String>, Arrows) {
    let block = doc
        .split("```mermaid")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .find(|block| block.contains("[\"gw-core<br>"))
        .expect("a diagram with gw-core in it");
    let boxes: BTreeMap<&str, &str> = block
        .lines()
        .filter_map(|line| line.trim().split_once("[\""))
        .filter_map(|(id, label)| Some((id, label.split_once("<br>")?.0)))
        .collect();
    let name = |id: &str| match boxes.get(id.trim()) {
        Some(name) => (*name).to_owned(),
        None => panic!("an arrow names {id}, which has no box"),
    };
    let arrows = block
        .lines()
        .filter_map(|line| line.split_once("-->"))
        .flat_map(|(from, to)| to.split('&').map(move |to| (from, to)))
        .map(|(from, to)| (name(from), name(to)))
        .collect();
    (boxes.values().map(|&n| n.to_owned()).collect(), arrows)
}

/// Whether following `arrows` leads from `from` to `to`.
fn leads(arrows: &Arrows, from: &str, to: &str) -> bool {
    let (mut seen, mut next) = (BTreeSet::new(), vec![from]);
    while let Some(at) = next.pop() {
        if at == to {
            return true;
        }
        if seen.insert(at) {
            next.extend(arrows.iter().filter(|(a, _)| a == at).map(|(_, b)| &**b));
        }
    }
    false
}

/// Each arrow is a dependency, and each dependency between crates shown is
/// an arrow or follows from some. The diagrams are drawn by hand, as which
/// crates to group and what to say of each takes judgment; what they claim
/// is checked here.
#[test]
fn crate_diagrams_match_the_manifests() {
    let root = root();
    // The name a crate goes by in the diagrams: its folder's, for the many
    // in `crates/plugins`, `crates/ops` and `crates/gpu`.
    let mut shown_as = BTreeMap::new();
    for (name, dir) in crates() {
        let group = ["plugins", "ops", "gpu"]
            .into_iter()
            .find(|g| dir.parent() == Some(&root.join("crates").join(g)));
        let shown = group.map_or_else(|| name.clone(), |g| format!("{g}/*"));
        shown_as.insert(name, (shown, dir));
    }
    let mut real = Arrows::new();
    for (from, dir) in shown_as.values() {
        for dep in dependencies(&dir.join("Cargo.toml")) {
            if let Some((to, _)) = shown_as.get(&dep.name)
                && dep.linked
                && from != to
            {
                real.insert((from.clone(), to.clone()));
            }
        }
    }

    for &(doc, all) in DIAGRAMS {
        let (names, arrows) = diagram(&std::fs::read_to_string(root.join(doc)).unwrap());
        for arrow @ (from, to) in &arrows {
            assert!(
                real.contains(arrow),
                "{doc} draws an arrow from {from} to {to}, which isn't a dependency"
            );
        }
        for (from, to) in &real {
            assert!(
                !names.contains(from) || !names.contains(to) || leads(&arrows, from, to),
                "{doc}: {from} depends on {to}, which no arrows lead to: draw one"
            );
        }
        for (shown, _) in shown_as.values().filter(|_| all) {
            assert!(
                names.contains(shown) || UNDRAWN.iter().any(|(name, _)| name == shown),
                "{doc} doesn't show {shown}: add a box for it"
            );
        }
    }
}
