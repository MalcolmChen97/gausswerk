//! What the health check measures (docs/notes/health-check.md): numbers to read, not a pass or
//! fail, so nothing here belongs in `check`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use crate::history;
use crate::shell::{Result, Shell, each_line};

const LONG_FUNCTION: usize = 100;
const TEST_VARIABLE: &str = "GAUSSWERK_TEST_";

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    match args {
        [] => long_functions(shell)?,
        ["--no-clippy"] => {}
        _ => return Err("usage: cargo xtask health [--no-clippy]".into()),
    }
    let files = shell.git(&["ls-files"])?;
    let files: Vec<&str> = files.lines().collect();
    long_files(shell, &files);
    unlisted_variables(shell, &files)?;
    let tag = shell.last_release()?;
    println!("\n== Comment lines since {tag} that may tell history");
    print!("{}", history::lines(shell, &[&tag])?);
    missing_paths(shell, &files);
    Ok(())
}

/// Clippy's findings with a lower threshold, from a copy of its settings. Takes a few minutes.
fn long_functions(shell: &Shell) -> Result {
    const THRESHOLD: &str = "too-many-lines-threshold = ";
    let mut settings = String::new();
    let mut kept = "";
    let text = fs::read_to_string(shell.root().join("clippy.toml"))?;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix(THRESHOLD) {
            kept = value;
            settings += &format!("{THRESHOLD}{LONG_FUNCTION}\n");
        } else {
            settings += &format!("{line}\n");
        }
    }
    println!("\n== Functions over {LONG_FUNCTION} lines (clippy.toml's threshold: {kept})");
    let folder = shell.root().join("target/xtask/health");
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("clippy.toml"), settings)?;

    let args = ["clippy", "--workspace", "--all-targets"];
    let mut clippy = shell.command("cargo", &args);
    clippy
        .arg("--message-format=short")
        .env("CLIPPY_CONF_DIR", folder);
    // By place, as a function is reported for each target its crate is built for.
    let mut functions = BTreeMap::new();
    let passed = each_line(clippy, |line| {
        let message = ": warning: this function has too many lines (";
        if let Some((place, count)) = line.split_once(message)
            && let Some((count, _)) = count.split_once('/')
            && let Ok(count) = count.parse::<usize>()
        {
            functions.insert(place.to_owned(), count);
        }
    })?;
    if !passed {
        return Err("clippy failed: `cargo clippy --workspace --all-targets` says why".into());
    }
    let mut functions: Vec<_> = functions.into_iter().collect();
    functions.sort_by_key(|(_, count)| Reverse(*count));
    for (place, count) in &functions {
        println!("{count} {place}");
    }
    println!("{} functions", functions.len());
    Ok(())
}

fn long_files(shell: &Shell, files: &[&str]) {
    println!("\n== The longest files outside tests");
    let mut lengths = Vec::new();
    for file in files {
        let mut parts = file.split('/');
        let is_test = parts.any(|part| matches!(part, "test" | "tests" | "test.rs" | "tests.rs"));
        if file.starts_with("crates/") && file.ends_with(".rs") && !is_test {
            lengths.push((text(shell, file).lines().count(), file));
        }
    }
    lengths.sort_unstable_by(|a, b| b.cmp(a));
    for (length, file) in lengths.iter().take(15) {
        println!("{length:>6} {file}");
    }
}

fn unlisted_variables(shell: &Shell, files: &[&str]) -> Result {
    println!("\n== {TEST_VARIABLE} variables docs/notes/testing.md doesn't list");
    let mut suffixes = BTreeSet::new();
    for file in files.iter().filter(|file| file.starts_with("crates/")) {
        let text = text(shell, file);
        for rest in text.split(TEST_VARIABLE).skip(1) {
            let is_part = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
            let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
            suffixes.insert(rest[..end].trim_end_matches('_').to_owned());
        }
    }
    suffixes.remove("");
    let docs = fs::read_to_string(shell.root().join("docs/notes/testing.md"))?;
    for suffix in suffixes {
        let name = format!("{TEST_VARIABLE}{suffix}");
        if !docs.contains(&name) && !docs.contains(&format!("`_{suffix}`")) {
            println!("{name}");
        }
    }
    Ok(())
}

fn missing_paths(shell: &Shell, files: &[&str]) {
    println!("\n== Paths in backticks that name no file");
    for file in files {
        let documents = [".md", ".rs", ".wgsl", ".wit"];
        if *file == "CHANGELOG.md" || !documents.iter().any(|end| file.ends_with(end)) {
            continue;
        }
        for line in text(shell, file).lines() {
            for path in line.split('`').skip(1).filter(|text| is_path(text)) {
                let named = |file: &&str| {
                    let start = file.strip_suffix(path);
                    start.is_some_and(|start| start.is_empty() || start.ends_with('/'))
                };
                if !files.iter().any(named) {
                    println!("{file}: {path}");
                }
            }
        }
    }
}

/// Whether `text` is a path to a file of a kind the repo has, in a folder.
fn is_path(text: &str) -> bool {
    let kinds = ["rs", "md", "wgsl", "wit", "toml", "sh", "yml"];
    let is_part = |c: char| c.is_ascii_alphanumeric() || "_./-".contains(c);
    text.chars().all(is_part)
        && text
            .split_once('/')
            .is_some_and(|(folder, _)| !folder.is_empty())
        && text
            .rsplit_once('.')
            .is_some_and(|(name, kind)| !name.ends_with('/') && kinds.contains(&kind))
}

/// The file's text, or none if it isn't text.
fn text(shell: &Shell, file: &str) -> String {
    fs::read_to_string(shell.root().join(file)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_have_a_folder_and_a_known_kind() {
        assert!(is_path("app/tests.rs"));
        assert!(is_path(".github/workflows/ci.yml"));
        assert!(!is_path("tests.rs"));
        assert!(!is_path("plugins/*/Cargo.toml"));
        assert!(!is_path("glam::camera/rh"));
        assert!(!is_path("crates/.rs"));
    }
}
