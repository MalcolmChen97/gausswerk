//! `gwcli`: Gausswerk without a window. Inspects, converts and processes
//! splat files and projects with the code and plugins the app uses,
//! for scripts and batches.
//!
//! ```sh
//! gwcli info scan.ply
//! gwcli run scan.ply --command "decimate percent=25 refine=false" --sh 1 -o scan_web.sog
//! gwcli run "scans/*.ply" --up=-y:+z -o "out/{stem}.spz"
//! ```

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod info;
mod plugins;
mod run;
mod scene;
mod steps;

use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "gwcli",
    version,
    about = "Gausswerk on the command line: inspect, convert and process Gaussian splat files"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Print what files hold: splat counts, SH bands, bounds, layers.
    Info(info::InfoArgs),
    /// Read files, apply steps in the order given and write the result.
    /// With no steps, converts between formats.
    #[command(visible_alias = "convert")]
    Run(Box<run::RunArgs>),
    /// List the commands `run --command` and recipes take, with their parameters.
    Commands,
}

fn main() -> ExitCode {
    // Parsed in two stages: the steps' order is only in the raw matches
    // (see `steps::StepArgs::ordered`), so they're kept beside the struct.
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let result = match &cli.action {
        Action::Info(args) => info::run(args),
        Action::Commands => {
            plugins::list();
            Ok(())
        }
        Action::Run(args) => {
            let (_, run_matches) = matches.subcommand().expect("clap requires a subcommand");
            run::run(args, args.steps.ordered(run_matches))
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
