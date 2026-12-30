//! Runs what CI (.github/workflows/ci.yml) runs, so a change that passes here passes there; the
//! quick ones first, which CI can't do as it checks dependencies before building. Keep the two
//! in step: a step added to CI goes here too.
//!
//! Windows can run out of virtual memory on a full build (os error 1455): set
//! `CARGO_BUILD_JOBS` to 4 then.

use std::time::Instant;
use std::{env, fs};

use crate::shell::{Result, Shell, run as run_command};
use crate::{fmt, lints, semver, sync, web};

/// Warnings are errors, after cargo's own arguments.
const DENY: [&str; 3] = ["--", "-D", "warnings"];

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    let mut quick = false;
    let mut shell = shell.clone();
    for arg in args {
        match *arg {
            "quick" => quick = true,
            // A backend no test finds, as on CI.
            "--no-gpu" => shell = shell.with("WGPU_BACKEND", "metal"),
            _ => return Err("usage: cargo xtask check [quick] [--no-gpu]".into()),
        }
    }
    let dylint = lints::available(&shell);
    quick_steps(&shell, dylint)?;
    if quick {
        println!("\nquick checks passed");
        return Ok(());
    }
    clippy_steps(&shell, dylint)?;
    dependency_steps(&shell)?;
    let tests = [
        "test",
        "--workspace",
        "--features",
        "gausswerk/wasm-plugins",
    ];
    step("Tests", || cargo(&shell, &tests))?;
    let title = "Tests, sandboxed plugins on the web's engine (wcmp, natively)";
    let tests = ["test", "-p", "gw-plugin-wasm", "--features", "wcmp"];
    step(title, || cargo(&shell, &tests))?;
    println!("\nall of CI's checks passed");
    Ok(())
}

fn quick_steps(shell: &Shell, dylint: bool) -> Result {
    step("Formatting", || fmt::run(shell, &["--check"]))?;
    step("Clippy", || {
        let mut clippy = shell.command("cargo", &["clippy", "--workspace", "--all-targets"]);
        // Cargo's own warnings fail it too, which `-D warnings` leaves: a crate without
        // `[lints] workspace = true`, say.
        run_command(clippy.args(DENY).env("CARGO_BUILD_WARNINGS", "deny"))
    })?;
    if dylint {
        step("Gausswerk's own lints", || lints::run(shell, &[]))
    } else {
        skipped("dylint", "Gausswerk's own lints (cargo xtask lints)");
        Ok(())
    }
}

/// What's linted and built beside the workspace as it is.
fn clippy_steps(shell: &Shell, dylint: bool) -> Result {
    if dylint {
        let title = "Tests, Gausswerk's own lints";
        step(title, || lints::run(shell, &["--test"]))?;
    }
    let app = ["clippy", "-p", "gausswerk"];
    let optional = ["--features", "wasm-plugins,automation"];
    step("Clippy, the app with its optional features", || {
        let args = [&app[..], &["--all-targets"], &optional, &DENY].concat();
        cargo(shell, &args)
    })?;
    step("Clippy, the web build", || {
        web::run(shell, &[&["cargo"], &app[..], &optional, &DENY].concat())
    })?;
    if dylint {
        let title = "Gausswerk's own lints, the web build";
        step(title, || lints::run(shell, &["--web"]))?;
    }
    let title = "Clippy, sandboxed plugins on the web's engine (wcmp)";
    step(title, || {
        let wcmp = [
            "-p",
            "gw-plugin-wasm",
            "--all-targets",
            "--features",
            "wcmp",
        ];
        cargo(shell, &[&["clippy"], &wcmp[..], &DENY].concat())
    })?;
    step("The app without its default features", || {
        cargo(
            shell,
            &["check", "-p", "gausswerk", "--no-default-features"],
        )
    })?;
    // The sandboxed plugins outside the workspace: the SDK, the built-in ones, the examples.
    step("Clippy, the guests in plugins/", || {
        for manifest in shell.plugin_manifests()? {
            outside(shell, "clippy", &manifest, &["--target", "wasm32-wasip2"])?;
        }
        Ok(())
    })?;
    // Built for this computer: what doesn't call the app runs without it.
    step("Tests, the guests in plugins/", || {
        for manifest in shell.plugin_manifests()? {
            outside(shell, "test", &manifest, &[])?;
        }
        Ok(())
    })?;
    step("Clippy and tests, xtask", || {
        outside(shell, "clippy", "xtask/Cargo.toml", &["--all-targets"])?;
        outside(shell, "test", "xtask/Cargo.toml", &[])
    })?;
    if cfg!(target_os = "linux") {
        return Ok(());
    }
    // Linux-only dependencies (Wayland's window decorations, say) that a Windows or macOS
    // build never compiles, as CI does. A check, not clippy, and without the default
    // features: it builds no C, so it needs no Linux compiler, which wasmtime (the sandbox
    // the built-in Measure, say, runs in) does. The Linux-only dependencies are the
    // window's, there either way. CI's `check` job runs on Linux, so it has no step for this.
    step("The app's Linux build", || {
        let linux = ["--target", "x86_64-unknown-linux-gnu"];
        let app = ["check", "-p", "gausswerk", "--no-default-features"];
        cargo(shell, &[&app[..], &linux].concat())
    })
}

fn dependency_steps(shell: &Shell) -> Result {
    step("Docs' links", || docs(shell))?;
    let title = "Generated files are current";
    step(title, || sync::run(shell, &["--check"]))?;
    if shell.has("cargo-deny") {
        step("Dependency licenses, bans and sources", || {
            cargo(shell, &["deny", "check", "licenses", "bans", "sources"])
        })?;
        // A warning on CI too, so a new advisory doesn't block every change.
        let advisories = step("Dependency advisories", || {
            cargo(shell, &["deny", "check", "advisories"])
        });
        if advisories.is_err() {
            println!("(advisories: warning only)");
        }
    } else {
        skipped("cargo-deny", "the dependency checks");
    }
    if shell.has("cargo-semver-checks") {
        step("The plugin API since the last release", || {
            semver::run(shell)
        })
    } else {
        skipped("cargo-semver-checks", "the plugin API's check");
        Ok(())
    }
}

/// Runs `check` under a heading, and says how long it took.
fn step(title: &str, check: impl FnOnce() -> Result) -> Result {
    println!("\n== {title}");
    let start = Instant::now();
    check()?;
    println!("-- {} s", start.elapsed().as_secs());
    Ok(())
}

fn skipped(program: &str, what: &str) {
    println!("\n== {program} not installed: skipping {what}");
}

fn cargo(shell: &Shell, args: &[&str]) -> Result {
    run_command(&mut shell.command("cargo", args))
}

/// Clippy or the tests of a project outside the workspace, all built in one folder, as they
/// have the same dependencies.
fn outside(shell: &Shell, what: &str, manifest: &str, args: &[&str]) -> Result {
    let mut command = shell.command("cargo", &[what, "--manifest-path", manifest]);
    command.args(args).env("CARGO_TARGET_DIR", "target/guests");
    match what {
        "clippy" => command.args(DENY),
        _ => command.arg("--quiet"),
    };
    run_command(&mut command)
}

/// Links in doc comments to items that were renamed or moved.
fn docs(shell: &Shell) -> Result {
    // Into an empty folder: each crate, one after the other, rewrites the search index they
    // share, which keeps what earlier runs left in it, so in a folder that's kept a crate
    // takes longer with every run.
    let target = env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into());
    let made = shell.root().join(target).join("doc");
    if made.exists() {
        fs::remove_dir_all(made)?;
    }
    let args = [
        "doc",
        "--workspace",
        "--no-deps",
        "--document-private-items",
    ];
    let mut command = shell.command("cargo", &args);
    command.args(["--features", "gausswerk/wasm-plugins"]);
    run_command(command.env("RUSTDOCFLAGS", "-D warnings"))
}
