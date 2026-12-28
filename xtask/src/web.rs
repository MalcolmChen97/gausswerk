//! Runs trunk on the web app, or cargo for the web. The app's Web Workers share the wasm
//! memory (the gw-threads crate), which needs std built with atomics, so a nightly toolchain
//! with rust-src, installed on first use, with clippy for CI's check of the web build. The
//! compiler's settings are in .cargo/config.toml, and the root's Trunk.toml names the page and
//! sends the isolation headers.

use std::env;

use crate::nightly::{self, NIGHTLY, WEB_TARGET};
use crate::shell::{Result, Shell, run as run_command};

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    let (program, args) = match args {
        [] => {
            return Err(
                "usage: cargo xtask web <trunk's arguments>, such as `serve --open`, or \
                        cargo xtask web cargo <arguments>"
                    .into(),
            );
        }
        ["cargo", args @ ..] => ("cargo", args),
        args => ("trunk", args),
    };
    nightly::install(shell, &["rust-src", "clippy"], Some(WEB_TARGET))?;
    let mut command = shell.command(program, args);
    command
        .env("RUSTUP_TOOLCHAIN", NIGHTLY)
        .env("CARGO_UNSTABLE_BUILD_STD", "std,panic_abort");
    // Apart from the desktop's, so that a build of one doesn't wait for the other's.
    if env::var_os("CARGO_TARGET_DIR").is_none() {
        command.env("CARGO_TARGET_DIR", "target/web");
    }
    if program == "cargo" {
        // Not for trunk, which names the target itself.
        command.env("CARGO_BUILD_TARGET", WEB_TARGET);
    }
    run_command(&mut command)
}
