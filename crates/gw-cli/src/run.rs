//! `gwcli run`: read, apply steps, write; one input at a time or all merged.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::scene::{self, count};
use crate::steps::{self, Options, Step, StepArgs};

/// What `{stem}` in the output path is replaced by.
const STEM: &str = "{stem}";

#[derive(clap::Args)]
pub(crate) struct RunArgs {
    /// Splat files (.ply, .spz, .splat, .sog, .ksplat, .glb) or projects
    /// (.gwproj). Wildcards are expanded: "scans/*.ply".
    #[arg(required = true)]
    inputs: Vec<String>,
    /// The file to write; its extension picks the format (.ply, .spz,
    /// .splat, .sog, .compressed.ply, .glb, or .gwproj to keep layers). With several inputs, put
    /// {stem} (the input's name without extension) in it: -o "out/{stem}.sog". A .glb
    /// keeps the scene's axes, though glTF is Y-up: turn a scan that's -Y up with --up=-y:+y.
    #[arg(short, long, value_name = "PATH")]
    output: String,
    /// Combine all inputs into one scene first, a layer each (the first
    /// input as it is, the others' visible layers with transforms baked in).
    #[arg(long)]
    merge: bool,
    /// Replace output files that already exist.
    #[arg(short, long)]
    force: bool,
    /// How much color differences hold back --decimate merges: 0 merges by
    /// shape alone, higher keeps color edges sharper.
    #[arg(long, value_name = "WEIGHT", default_value_t = gw_op_decimate::DecimateSettings::default().color_detail)]
    color_detail: f32,
    /// Print errors only.
    #[arg(short, long)]
    quiet: bool,
    #[command(flatten)]
    pub steps: StepArgs,
}

/// One output and the inputs it's made from.
struct Job {
    inputs: Vec<PathBuf>,
    output: PathBuf,
}

pub(crate) fn run(args: &RunArgs, steps: Vec<Step>) -> Result<(), String> {
    let jobs = plan(args)?;
    let options = Options {
        color_detail: args.color_detail,
        quiet: args.quiet,
    };
    let log = |message: String| {
        if !args.quiet {
            eprintln!("{message}");
        }
    };
    let mut failed = 0;
    for job in &jobs {
        if let Err(e) = run_job(job, &steps, &options, &log) {
            eprintln!("error: {e}");
            failed += 1;
        }
    }
    match failed {
        0 => Ok(()),
        n => Err(format!("{n} of {} outputs failed", jobs.len())),
    }
}

/// Works out every output before anything is read, so that a mistake in
/// the arguments costs nothing.
fn plan(args: &RunArgs) -> Result<Vec<Job>, String> {
    let inputs = expand(&args.inputs)?;
    let templated = args.output.contains(STEM);
    let output_for =
        |input: &PathBuf| PathBuf::from(args.output.replace(STEM, &scene::stem(input)));
    let jobs = if args.merge {
        vec![Job {
            output: output_for(&inputs[0]),
            inputs,
        }]
    } else {
        if inputs.len() > 1 && !templated {
            return Err(format!(
                "{} inputs would all be written to {}: put {STEM} in the output path, \
                 or pass --merge to combine them",
                inputs.len(),
                args.output
            ));
        }
        inputs
            .into_iter()
            .map(|input| Job {
                output: output_for(&input),
                inputs: vec![input],
            })
            .collect()
    };
    let mut seen = HashSet::new();
    for job in &jobs {
        if !seen.insert(&job.output) {
            return Err(format!(
                "two inputs have the same name, so both would be written to {}",
                job.output.display()
            ));
        }
        if job.output.exists() && !args.force {
            return Err(format!(
                "{} exists (pass --force to replace it)",
                job.output.display()
            ));
        }
    }
    Ok(jobs)
}

fn run_job(
    job: &Job,
    steps: &[Step],
    options: &Options,
    log: &impl Fn(String),
) -> Result<(), String> {
    let mut inputs = job.inputs.iter();
    let first = inputs.next().expect("a job has inputs");
    let (scene, time) = steps::timed(|| scene::read_for_edit(first));
    let mut scene = scene?;
    log(format!(
        "read {} ({}, {} splats, {:.1} s)",
        first.display(),
        scene.kind,
        count(scene.document.live_count()),
        time.as_secs_f32()
    ));
    for path in inputs {
        let other = scene::read_for_edit(path)?;
        let splats = other.document.live_count();
        scene::merge(&mut scene, other)?;
        log(format!(
            "merged {} ({} splats)",
            path.display(),
            count(splats)
        ));
    }
    for step in steps {
        let (message, time) = steps::timed(|| step.apply(&mut scene.document, options));
        log(format!("  {message} ({:.1} s)", time.as_secs_f32()));
    }
    let (note, time) = steps::timed(|| scene::write(scene, &job.output));
    log(format!(
        "wrote {} ({}, {:.1} s)",
        job.output.display(),
        note?,
        time.as_secs_f32()
    ));
    Ok(())
}

/// The input paths, with wildcards expanded (shells on Windows leave that
/// to the program). A pattern that matches nothing is an error.
pub(crate) fn expand(inputs: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for input in inputs {
        if !input.contains(['*', '?', '[']) {
            paths.push(PathBuf::from(input));
            continue;
        }
        let matched = glob::glob(input).map_err(|e| format!("{input}: {e}"))?;
        let before = paths.len();
        for path in matched {
            paths.push(path.map_err(|e| e.to_string())?);
        }
        if paths.len() == before {
            return Err(format!("{input}: no files match"));
        }
    }
    Ok(paths)
}
