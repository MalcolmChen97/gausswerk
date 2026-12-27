//! Reading the sources and manifests the conventions are checked in.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The workspace's root folder.
pub(super) fn root() -> PathBuf {
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    app.parent().and_then(Path::parent).unwrap().to_path_buf()
}

/// The Rust files under `dir`, recursively, in order.
pub(super) fn rust_files(dir: &Path) -> Vec<PathBuf> {
    files_with(dir, &["rs"])
}

/// The files under `dir` with one of `extensions`, recursively, in order.
pub(super) fn files_with(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_with(&path, extensions));
        } else if (path.extension()).is_some_and(|e| extensions.iter().any(|x| e == *x)) {
            files.push(path);
        }
    }
    files.sort();
    files
}

/// Whether `file` holds tests only: a `tests.rs` or a file in a `tests`
/// folder (`#[cfg(test)] mod tests;` and the modules under it).
pub(super) fn is_test_file(file: &Path) -> bool {
    file.file_name().is_some_and(|n| n == "tests.rs")
        || file.components().any(|c| c.as_os_str() == "tests")
}

/// `file`'s code, without its test module (which comes last, by
/// convention) and with its comment lines blanked, so a line's number in it
/// is its number in the file.
pub(super) fn code(file: &Path) -> String {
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

/// The kinds of the enum `name` in `code`, in order; `None` if it isn't there.
pub(super) fn kinds(code: &str, name: &str) -> Option<Vec<String>> {
    let (_, body) = code.split_once(&format!("enum {name} {{\n"))?;
    let (body, _) = body.split_once("\n}")?;
    // Kinds start a line at the enum's indent; their fields are deeper.
    let kinds = body
        .lines()
        .filter_map(|line| line.strip_prefix("    "))
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
        .map(|rest| rest.chars().take_while(|c| c.is_alphanumeric()).collect());
    Some(kinds.collect())
}

/// The code gw-core's edits are defined in.
pub(super) fn edit_code() -> String {
    let src = root().join("crates/gw-core/src");
    ["edit.rs", "edit/layer_change.rs"]
        .map(|f| code(&src.join(f)))
        .join("\n")
}

/// The code of the files under `dir` that aren't tests, each with its path.
pub(super) fn code_under(dir: &Path) -> Vec<(PathBuf, String)> {
    let files = rust_files(dir).into_iter().filter(|f| !is_test_file(f));
    files.map(|f| (f.clone(), code(&f))).collect()
}

/// The workspace's crates: package name and folder.
pub(super) fn crates() -> Vec<(String, PathBuf)> {
    let root = root();
    let mut crates = Vec::new();
    for parent in ["crates", "crates/plugins", "crates/ops", "crates/gpu"] {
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
pub(super) struct Dependency {
    pub(super) name: String,
    /// Built into the crate: not a dev- or build-dependency.
    pub(super) linked: bool,
    /// Only with a feature that names it.
    pub(super) optional: bool,
    /// Taken without its default features.
    pub(super) bare: bool,
}

/// The dependencies `manifest` names, in all its dependency tables.
pub(super) fn dependencies(manifest: &Path) -> Vec<Dependency> {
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
                    optional: false,
                    bare: false,
                });
            }
        } else if let Some(linked) = table
            && !line.starts_with('#')
            && let Some((name, _)) = line.split_once(['=', '.'])
            && !name.trim().is_empty()
        {
            let name = name.trim().to_owned();
            found.push(Dependency {
                name,
                linked,
                optional: line.contains("optional = true"),
                bare: line.contains("default-features = false"),
            });
        }
    }
    found
}

/// Whether `text` has `word` with no identifier character either side.
pub(super) fn has_word(text: &str, word: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(ident)
            && !text[at + word.len()..].chars().next().is_some_and(ident)
    })
}

/// The names `code` reaches through the path `prefix` (`gw_core::`): from
/// `gw_core::a::f` and `gw_core::{b::G, c::{..}}`, `a`, `b` and `c`.
pub(super) fn names_under(code: &str, prefix: &str) -> BTreeSet<String> {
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
pub(super) fn string_literals(code: &str) -> Vec<(usize, String)> {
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
