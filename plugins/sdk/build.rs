//! Makes the `names` module (`$OUT_DIR/names.rs`) from the app's
//! `wit/names.txt`: a module per set the WIT file names by strings, a
//! constant per name, upper case with `_` for what isn't a letter or
//! digit, or the identifier the file gives a name that makes none. And its
//! `tool` module, from the ids the app keeps of its built-in tools.

use std::fmt::Write;

const NAMES: &str = "../../crates/gw-plugin-wasm/wit/names.txt";
/// The app's built-in items, `<kind> <id>` a line.
const IDS: &str = "../../crates/gausswerk/built_in_ids.txt";

fn main() {
    println!("cargo::rerun-if-changed={NAMES}");
    println!("cargo::rerun-if-changed={IDS}");
    let mut text = std::fs::read_to_string(NAMES).expect("the app's wit/names.txt");
    let ids = std::fs::read_to_string(IDS).expect("the app's built_in_ids.txt");
    text.push_str("\n[tool] A built-in tool: `app-control.set-tool`, `app-event.name`.\n");
    for id in ids.lines().filter_map(|line| line.strip_prefix("tool ")) {
        text.push_str(id);
        text.push('\n');
    }
    let mut out = String::new();
    let mut open = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((set, doc)) = heading(line) {
            if open {
                out.push_str("}\n");
            }
            writeln!(
                out,
                "#[doc = {doc:?}]\npub mod {} {{",
                set.replace('-', "_")
            )
            .unwrap();
            open = true;
            continue;
        }
        let (name, alias) = line
            .split_once(' ')
            .map_or((line, None), |(n, a)| (n, Some(a.trim())));
        let id: String = alias
            .unwrap_or(name)
            .chars()
            .map(|c| match c.is_ascii_alphanumeric() {
                true => c.to_ascii_uppercase(),
                false => '_',
            })
            .collect();
        let doc = format!("`{name:?}`");
        writeln!(
            out,
            "    #[doc = {doc:?}]\n    pub const {id}: &str = {name:?};"
        )
        .unwrap();
    }
    if open {
        out.push_str("}\n");
    }
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("names.rs");
    std::fs::write(path, out).unwrap();
}

/// A set's heading, `[set] what it is`: its name, a word (which tells it
/// from key `[`), and what it is.
fn heading(line: &str) -> Option<(&str, &str)> {
    let (set, doc) = line.strip_prefix('[')?.split_once(']')?;
    let word = !set.is_empty() && set.chars().all(|c| c.is_ascii_lowercase() || c == '-');
    word.then(|| (set, doc.trim()))
}
