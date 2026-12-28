//! Formats the workspace as `cargo fmt --all` does, and the Rust code outside it (the guests
//! in `plugins/`, the lints, this program), then groups each block of imports (std, other
//! crates, then this crate's `self::`, `super::` and `crate::`) and merges them per module.
//! rustfmt can't tell a child module from a crate, so a path into one is written
//! `self::child::..`.
//!
//! Both rustfmts run: editors format with the stable one, which has to leave the nightly's
//! output as it is.

use std::process::Command;

use crate::nightly::{self, NIGHTLY};
use crate::shell::{Result, Shell, run as run_command, succeeds};

/// Nightly-only options, so they're passed here rather than in a rustfmt.toml, where stable
/// rustfmt would warn about them on every run.
const IMPORTS: &str = "group_imports=StdExternalCrate,imports_granularity=Module";

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    let check = match args {
        [] => false,
        ["--check"] => true,
        _ => return Err("usage: cargo xtask fmt [--check]".into()),
    };
    for mut command in commands(shell, check)? {
        run_command(&mut command)?;
    }
    Ok(())
}

/// Whether the code is formatted, without showing what isn't.
pub(crate) fn is_formatted(shell: &Shell) -> Result<bool> {
    let mut commands = commands(shell, true)?;
    Ok(commands.iter_mut().all(succeeds))
}

fn commands(shell: &Shell, check: bool) -> Result<Vec<Command>> {
    nightly::install(shell, &["rustfmt"], None)?;
    let mut others = shell.plugin_manifests()?;
    others.extend(["lints/Cargo.toml".into(), "xtask/Cargo.toml".into()]);
    let mut projects = vec![vec!["--all"]];
    projects.extend(others.iter().map(|path| vec!["--manifest-path", path]));

    let toolchain = format!("+{NIGHTLY}");
    let mut commands = Vec::new();
    for project in &projects {
        let mut stable = shell.command("cargo", &["fmt"]);
        let mut imports = shell.command("cargo", &[&toolchain, "fmt"]);
        for command in [&mut stable, &mut imports] {
            command.args(project);
            if check {
                command.arg("--check");
            }
        }
        imports.args(["--", "--config", IMPORTS]);
        commands.extend([stable, imports]);
    }
    Ok(commands)
}
