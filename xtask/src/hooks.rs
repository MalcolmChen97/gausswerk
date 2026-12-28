//! The commit hooks `.githooks` has git run. Enabled per clone with
//! `git config core.hooksPath .githooks`.

use std::fs;

use crate::shell::{Result, Shell};
use crate::{fmt, history, sync};

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    match args {
        ["pre-commit"] => pre_commit(shell),
        ["commit-msg", message] => commit_msg(shell, message),
        _ => Err("usage: cargo xtask hook pre-commit | commit-msg <file>".into()),
    }
}

/// Stops a commit whose code isn't formatted, as CI would; builds the sandboxed plugins built
/// into the app whose files it changes, and adds them to it; and lists comment lines it adds
/// that may tell history (a warning only). Clippy and the tests are left to
/// `cargo xtask check`: too slow for every commit.
fn pre_commit(shell: &Shell) -> Result {
    if !fmt::is_formatted(shell)? {
        return Err(
            "the code isn't formatted. Run `cargo xtask fmt`, add it, commit again.".into(),
        );
    }
    sync::run(shell, &["built-in", "--staged"])?;
    let found = history::lines(shell, &["--cached"])?;
    if !found.is_empty() {
        eprint!(
            "pre-commit: these added lines may tell history; say how the code is instead\n\
             (.claude/skills/code-comments), unless they're about the program's own state:\n\
             {found}"
        );
    }
    Ok(())
}

/// A change to what users or plugin authors get (the built-in plugins, the plugin API, the kit,
/// the sandboxed plugins' contract) comes with its CHANGELOG.md line, under "Unreleased"
/// (CONTRIBUTING.md, "Docs"). A commit that needs none (tests, a refactor nobody sees) says so
/// with a line of its own in the message:
///
/// ```text
/// Changelog: none (tests only)
/// ```
///
/// When amending, only what the amend adds is looked at, so a commit that had its line may need
/// that one then.
fn commit_msg(shell: &Shell, message: &str) -> Result {
    let staged = shell.git(&["diff", "--cached", "--name-only"])?;
    let watched: Vec<&str> = staged.lines().filter(|file| is_watched(file)).collect();
    if watched.is_empty() || staged.lines().any(|file| file == "CHANGELOG.md") {
        return Ok(());
    }
    // Lossy: a message in another encoding is git's business.
    let message = fs::read(shell.root().join(message))?;
    let message = String::from_utf8_lossy(&message).to_lowercase();
    if message
        .lines()
        .any(|line| line.starts_with("changelog: none"))
    {
        return Ok(());
    }
    Err(format!(
        "this changes plugins or the plugin API, but not CHANGELOG.md:\n  {}\n\
         Add its line under \"Unreleased\" (a \"**Breaking: ...**\" one under Plugin API if it \
         breaks plugins), or say \"Changelog: none (why)\" in the message.",
        watched.join("\n  ")
    )
    .into())
}

fn is_watched(file: &str) -> bool {
    let Some(path) = file.strip_prefix("crates/") else {
        return false;
    };
    let folders = [
        "gw-plugin-api/src/",
        "gw-plugin-kit/src/",
        "gw-plugin-wasm/wit/",
    ];
    // `plugins/<name>/src/..`
    let built_in = path
        .strip_prefix("plugins/")
        .and_then(|path| path.split_once('/'));
    folders.iter().any(|folder| path.starts_with(folder))
        || built_in.is_some_and(|(_, path)| path.starts_with("src/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_and_their_api_are_watched() {
        assert!(is_watched("crates/plugins/crop/src/lib.rs"));
        assert!(is_watched("crates/gw-plugin-api/src/lib.rs"));
        assert!(!is_watched("crates/plugins/crop/Cargo.toml"));
        assert!(!is_watched("crates/gw-core/src/lib.rs"));
        assert!(!is_watched("plugins/measure/src/lib.rs"));
    }
}
