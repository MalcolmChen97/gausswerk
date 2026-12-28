//! The nightly toolchain, for what stable can't do: the imports' formatting (`fmt`), the web
//! app (`web`) and Gausswerk's own lints (`lints`).

use crate::shell::{Result, Shell, read, run};

/// Pinned, as rust-toolchain.toml pins stable: CI installs what this names on every run, so
/// with plain `nightly` a new one's rustfmt or clippy could fail CI on code that passed
/// `cargo xtask check`. Bump it in a commit of its own, with whatever the new one asks for.
///
/// One that clippy was synced with (the date in its rust-toolchain.toml at some commit): on
/// others dylint's driver can panic at start, on names both the compiler and clippy define.
pub(crate) const NIGHTLY: &str = "nightly-2026-12-24";

pub(crate) const WEB_TARGET: &str = "wasm32-unknown-unknown";

/// Installs the nightly with `components`, and the standard library of `target`, unless it's
/// there.
pub(crate) fn install(shell: &Shell, components: &[&str], target: Option<&str>) -> Result {
    let list = ["component", "list", "--toolchain", NIGHTLY, "--installed"];
    let mut list = shell.command("rustup", &list);
    // It fails, saying so, when the toolchain isn't installed at all.
    let installed = if crate::shell::succeeds(&mut list) {
        read(&mut list)?
    } else {
        String::new()
    };
    // Most names are followed by the computer's own target.
    let has = |name: &str| installed.lines().any(|line| line.starts_with(name));
    if components.iter().all(|name| has(name))
        && target.is_none_or(|target| has(&format!("rust-std-{target}")))
    {
        return Ok(());
    }
    eprintln!("xtask: installing {NIGHTLY} with {}", components.join(", "));
    let mut install = shell.command("rustup", &["toolchain", "install", NIGHTLY]);
    install.args(["--profile", "minimal", "--no-self-update"]);
    install.args(["--component", &components.join(",")]);
    if let Some(target) = target {
        install.args(["--target", target]);
    }
    run(&mut install)
}
