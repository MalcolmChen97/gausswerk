//! Compares what plugins build against with the last release's: the plugin API and the crates
//! in [`LIBRARIES`], and the versions of the others' crates the API re-exports (egui, glam,
//! ...), whose types plugins' code uses. While at 0.x a minor release may break plugins
//! (docs/plugins.md, "Across releases"), but CHANGELOG.md must say so: a breaking change passes
//! only with a "**Breaking: ...**" line under "Unreleased".
//!
//! It can't tell which breaking line goes with which change, so once Unreleased has one, a
//! second breaking change passes too: its report still prints, so read it.

use std::collections::BTreeSet;
use std::fs;

use crate::shell::{Result, Shell, each_line, succeeds};

/// The plugin API (gw-plugin-api, its part gw-plugin-headless, gw-plugin-kit), the app as a
/// library, the session plugins' tests run on and the crates of ours the API re-exports
/// (gw-core, gw-maths), each checked itself, as cargo-semver-checks doesn't look into
/// re-exports.
const LIBRARIES: [&str; 7] = [
    "gausswerk",
    "gw-plugin-api",
    "gw-plugin-headless",
    "gw-plugin-kit",
    "gw-session",
    "gw-core",
    "gw-maths",
];

/// Where the versions of the crates the API re-exports are.
const MANIFESTS: [&str; 2] = ["Cargo.toml", "crates/gw-plugin-api/Cargo.toml"];

pub(crate) fn run(shell: &Shell) -> Result {
    let tag = shell.last_release()?;
    let mut command = shell.command("cargo", &["semver-checks"]);
    for name in LIBRARIES {
        // A library newer than the release has nothing to compare with.
        let source = format!("{tag}:crates/{name}/src/lib.rs");
        if succeeds(&mut shell.command("git", &["cat-file", "-e", &source])) {
            command.args(["--package", name]);
        }
    }
    command.args(["--baseline-rev", &tag]);

    let mut now = String::new();
    let mut then = String::new();
    for manifest in MANIFESTS {
        now += &fs::read_to_string(shell.root().join(manifest))?;
        then += &shell.git(&["show", &format!("{tag}:{manifest}")])?;
    }
    let api = fs::read_to_string(shell.root().join("crates/gw-plugin-api/src/lib.rs"))?;
    let others = re_exported(&api);
    let (now, then) = (versions(&now, &others), versions(&then, &others));

    println!("Plugin API since {tag}:");
    let mut breaks = false;
    let passed = each_line(command, |line| {
        println!("{line}");
        breaks |= line.starts_with("--- failure");
    })?;
    // Breaking changes are reported as failed lints; anything else (a build that fails) is
    // an error as it is.
    if !passed && !breaks {
        return Err("cargo-semver-checks failed without a report".into());
    }
    if now != then {
        println!("Crates the API re-exports, at other versions (< then, > now):");
        for (name, version) in then.difference(&now) {
            println!("< {name} {version}");
        }
        for (name, version) in now.difference(&then) {
            println!("> {name} {version}");
        }
    } else if passed {
        return Ok(());
    }
    let changelog = fs::read_to_string(shell.root().join("CHANGELOG.md"))?;
    if unreleased(&changelog).any(|line| line.contains("**Breaking")) {
        println!("(breaking changes since {tag}, which CHANGELOG.md's Unreleased notes)");
        return Ok(());
    }
    Err(format!(
        "the plugin API breaks plugins built against {tag} (above), and CHANGELOG.md doesn't \
         say so: add a \"**Breaking: ...**\" line under Unreleased, Plugin API, saying what to \
         change."
    )
    .into())
}

/// The crates of others that `source` re-exports, by its `pub use` lines, as manifests name
/// them.
fn re_exported(source: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in source.lines() {
        let Some(path) = line.strip_prefix("pub use ") else {
            continue;
        };
        if let Some((name, _)) = path.split_once([':', ';'])
            && is_name(name)
            && !name.starts_with("gw_")
        {
            names.insert(name.replace('_', "-"));
        }
    }
    names
}

/// The version each of `crates` has in the manifests' text, by the part that breaks (0.36 of
/// 0.36.2, 1 of 1.0.229).
fn versions(manifests: &str, crates: &BTreeSet<String>) -> BTreeSet<(String, String)> {
    let mut versions = BTreeSet::new();
    for line in manifests.lines() {
        let Some((name, value)) = line.split_once(" = ") else {
            continue;
        };
        let name = name.replace('_', "-");
        if !crates.contains(&name) {
            continue;
        }
        // Every other piece is in quotes.
        let quoted = value.split('"').skip(1).step_by(2);
        if let Some(version) = quoted.filter_map(breaking_part).last() {
            versions.insert((name, version));
        }
    }
    versions
}

fn breaking_part(version: &str) -> Option<String> {
    let mut parts = version.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    Some(if major == 0 {
        format!("0.{minor}")
    } else {
        major.to_string()
    })
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

/// The lines of the changelog's "Unreleased" section.
fn unreleased(changelog: &str) -> impl Iterator<Item = &str> {
    changelog
        .lines()
        .skip_while(|line| !line.starts_with("## Unreleased"))
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn re_exports_are_others_crates() {
        let source = "pub use egui;\npub use transform_gizmo_egui::math;\npub use gw_core;\n\
                      pub use self::Tool;\nuse glam;\n";
        let names = re_exported(source);
        assert!(names.contains("egui") && names.contains("transform-gizmo-egui"));
        assert!(!names.iter().any(|name| name == "gw-core" || name == "glam"));
    }

    #[test]
    fn versions_are_the_part_that_breaks() {
        let crates = ["egui", "serde", "glam"].map(String::from).into();
        let manifests = "egui = \"0.36.2\"\nserde = { version = \"1.0.229\", features = [\"derive\"] }\n\
                         glam = { workspace = true }\nother = \"2.0\"\n";
        let expected = [("egui", "0.36"), ("serde", "1")];
        let expected = expected.map(|(name, version)| (name.into(), version.into()));
        assert_eq!(versions(manifests, &crates), expected.into());
    }

    #[test]
    fn unreleased_ends_at_the_last_release() {
        let changelog = "# Changelog\n## Unreleased\nnew\n### Added\n## 0.8.0\nold\n";
        assert!(unreleased(changelog).eq(["new", "### Added"]));
    }
}
