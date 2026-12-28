//! Gausswerk's development commands, in Rust so that they run alike in any shell on any
//! system: `cargo xtask <command>` from the repository's root (an alias in
//! `.cargo/config.toml`). On the standard library alone, so there's little to build first.

mod check;
mod editor;
mod fmt;
mod health;
mod history;
mod hooks;
mod lints;
mod nightly;
mod semver;
mod shell;
mod sync;
mod web;

use std::process::ExitCode;

use shell::{Result, Shell};

const HELP: &str = "\
Gausswerk's development commands. Run them from the repository's root.

  cargo xtask fmt [--check]        format the code and group its imports
  cargo xtask check                all of CI's checks: before a push
  cargo xtask check quick          formatting, clippy and Gausswerk's own lints: before a commit
      --no-gpu                     with either: GPU tests skip, as on CI
  cargo xtask web <trunk's arguments>
                                   the web app: `cargo xtask web serve --open`
  cargo xtask web cargo <arguments>
                                   cargo for the web: `cargo xtask web cargo clippy -p gausswerk`
  cargo xtask lints                Gausswerk's own lints (lints/) on the workspace
      --web                        on the web app, for the code only the web's build has
      --test                       the lints' own tests
  cargo xtask sync                 remake the files made from others
      contract                     only the unreleased contract's copies and guests
      built-in [--staged]          only the built-in sandboxed plugins (those staged)
      --check                      fail if the license notices are stale, or a release's guests
  cargo xtask semver               compare what plugins build against with the last release
  cargo xtask health [--no-clippy] the health check's measurements (docs/notes/health-check.md)
  cargo xtask history-words <what git diff takes>
                                   added comment lines that may tell history

Run by other programs:

  cargo xtask editor-check         clippy and the lints as JSON, for an editor
  cargo xtask hook <name> ..       a commit hook (.githooks)
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // As `&str`s, which patterns can match.
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result {
    let shell = Shell::new()?;
    let Some((command, args)) = args.split_first() else {
        print!("{HELP}");
        return Ok(());
    };
    match *command {
        "help" | "--help" | "-h" => {
            print!("{HELP}");
            Ok(())
        }
        "check" => check::run(&shell, args),
        "editor-check" => editor::run(&shell),
        "fmt" => fmt::run(&shell, args),
        "health" => health::run(&shell, args),
        "history-words" => history::run(&shell, args),
        "hook" => hooks::run(&shell, args),
        "lints" => lints::run(&shell, args),
        "semver" => semver::run(&shell),
        "sync" => sync::run(&shell, args),
        "web" => web::run(&shell, args),
        unknown => Err(format!("no command `{unknown}`: `cargo xtask` lists them").into()),
    }
}
