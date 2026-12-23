//! That the lists of an enum's kinds have them all.

use super::sources::*;

/// An enum's `ALL` lists every kind it has: what goes through the kinds (the rails'
/// groups, a panel's choices, the names sandboxed plugins use) would leave one
/// out without a word. A set of flags' `ALL` (`AppliesTo`) lists every flag, the
/// constants of a single bit.
#[test]
fn every_all_lists_every_kind() {
    let mut checked = 0;
    let mut missing = Vec::new();
    for (file, code) in code_under(&root().join("crates")) {
        for block in code.split("\nimpl ").skip(1) {
            let Some((name, body)) = block.split_once(" {\n") else {
                continue;
            };
            let body = body.split_once("\n}").map_or(body, |(body, _)| body);
            let Some((_, list)) = body.split_once("const ALL: [") else {
                continue;
            };
            let list = list.split_once("= [").and_then(|(_, l)| l.split_once("];"));
            let (list, _) = list.unwrap_or_else(|| panic!("{name}::ALL isn't a list as written"));
            let flags = || {
                let constants = body.lines().filter_map(|l| {
                    let (name, value) = l
                        .trim()
                        .strip_prefix("pub const ")?
                        .split_once(": Self = ")?;
                    value.starts_with("Self(1").then(|| name.to_owned())
                });
                constants.collect()
            };
            let all: Vec<String> = kinds(&code, name).unwrap_or_else(flags);
            // Values put together from others' kinds, which neither is a list of.
            if all.is_empty() {
                continue;
            }
            checked += 1;
            for kind in all.iter().filter(|kind| !has_word(list, kind)) {
                missing.push(format!("{name}::{kind} ({})", file.display()));
            }
        }
    }
    assert!(checked > 0, "no `ALL` found");
    assert!(
        missing.is_empty(),
        "not in their `ALL`:\n{}",
        missing.join("\n")
    );
}
