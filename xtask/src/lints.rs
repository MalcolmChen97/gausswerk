//! Runs Gausswerk's own lint rules (`lints/`: each lint's doc says what it asks, why, and what
//! to do instead) on the workspace with dylint, as clippy runs its own. The lints are built on
//! the pinned nightly, whose compiler this installs on first use.

use std::fs;

use crate::nightly::{self, NIGHTLY, WEB_TARGET};
use crate::shell::{Result, Shell, run as run_command};

/// What the lints run on, with the app's optional features, whose code no other run lints.
/// An editor's check runs the same, so that neither builds again what the other has.
pub(crate) const WORKSPACE: [&str; 7] = [
    "dylint",
    "--all",
    "--",
    "--workspace",
    "--all-targets",
    "--features",
    "gausswerk/wasm-plugins,gausswerk/automation",
];

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    keep_toolchain(shell)?;
    nightly::install(shell, &["rustc-dev", "llvm-tools"], None)?;
    // `unknown_lints`: the workspace allows it, as only dylint knows these lints' names.
    let flags = "-D warnings -D unknown_lints";
    match args {
        [] => {
            let mut command = shell.command("cargo", &WORKSPACE);
            run_command(command.env("DYLINT_RUSTFLAGS", flags))
        }
        ["--web"] => {
            // For what rebuilding std needs, as the `web` command does. Not through that one,
            // whose variables would have dylint build the lints for the web too.
            nightly::install(shell, &["rust-src"], Some(WEB_TARGET))?;
            let mut command = shell.command("cargo", &["dylint", "--all", "--"]);
            command
                .args(["-p", "gausswerk", "--features", "wasm-plugins,automation"])
                .args(["--target", WEB_TARGET, "-Zbuild-std=std,panic_abort"]);
            run_command(command.env("DYLINT_RUSTFLAGS", flags))
        }
        ["--test"] => {
            let mut command = shell.command("cargo", &["test", "--locked"]);
            // Under target/, where CI caches it.
            command.env("CARGO_TARGET_DIR", shell.root().join("target/lints"));
            run_command(command.current_dir(shell.root().join("lints")))
        }
        _ => Err("usage: cargo xtask lints [--web | --test]".into()),
    }
}

/// Whether dylint is installed, which these lints need and little else does.
pub(crate) fn available(shell: &Shell) -> bool {
    shell.has("cargo-dylint") && shell.has("dylint-link")
}

/// Writes the lints' rust-toolchain.toml if it names another nightly, and fails then, as the
/// clippy they build on has to follow.
fn keep_toolchain(shell: &Shell) -> Result {
    let made = format!(
        "# Made by `cargo xtask lints` from the nightly xtask/src/nightly.rs pins: change it there.
[toolchain]
channel = \"{NIGHTLY}\"
components = [\"llvm-tools-preview\", \"rustc-dev\"]
"
    );
    let file = shell.root().join("lints/rust-toolchain.toml");
    if fs::read_to_string(&file)?.replace('\r', "") == made {
        return Ok(());
    }
    fs::write(&file, made)?;
    Err(format!(
        "remade lints/rust-toolchain.toml for {NIGHTLY}. Set clippy_utils in lints/Cargo.toml \
         to clippy's revision for it, and run this again."
    )
    .into())
}
