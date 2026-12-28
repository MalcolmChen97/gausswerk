//! What an editor runs on save to show clippy's findings and those of Gausswerk's own lints
//! (`lints/`) in the code: both, as cargo's JSON on stdout. .vscode/settings.json has
//! rust-analyzer call it for each of its projects, through git (the reason is there).
//!
//! Without dylint, and in the projects outside the workspace, which those lints aren't about,
//! it's clippy alone.

use std::env;

use crate::lints;
use crate::shell::{Result, Shell, run as run_command};

const JSON: [&str; 2] = [
    "--keep-going",
    "--message-format=json-diagnostic-rendered-ansi",
];

pub(crate) fn run(shell: &Shell) -> Result {
    // git runs an alias from the repository's root, and gives the folder it was called in.
    let project = env::var("GIT_PREFIX").unwrap_or_default();
    let mut clippy = shell.command("cargo", &["clippy", "--workspace", "--all-targets"]);
    clippy
        .args(JSON)
        .current_dir(shell.root().join(&project))
        // rust-analyzer's own folder (`rust-analyzer.cargo.targetDir` in
        // .vscode/settings.json has why).
        .env("CARGO_TARGET_DIR", "target/rust-analyzer");
    let clippy = run_command(&mut clippy);
    if project.is_empty() && lints::available(shell) {
        run_command(shell.command("cargo", &lints::WORKSPACE).args(JSON))?;
    }
    clippy
}
