//! The processing steps of `gwcli run`, parsed from the command line in the
//! order given and applied to a document as the app's edits.

use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::{ArgAction, ArgMatches};
use glam::{EulerRot, Quat, Vec3};
use gw_core::progress::Progress;
use gw_core::scene_setup::SceneMove;
use gw_core::{Document, Edit, History, Named, UpAxis};
use gw_op_decimate::{Budget, DecimateSettings, DecimateSource};

use crate::scene;

/// The steps' options. Each may be given several times; they run in the
/// order they appear on the command line.
#[derive(clap::Args)]
#[command(next_help_heading = "Steps (run in the order given, each may repeat)")]
pub(crate) struct StepArgs {
    /// Merge splats down to a count (1000000, 1.5M, 250k) or a share of
    /// them (50%). Splats only merge within their layer.
    #[arg(long, value_name = "COUNT|SHARE%", value_parser = parse_budget)]
    decimate: Vec<Budget>,
    /// Drop view-dependent color above this SH band (0 keeps base colors only).
    #[arg(long, value_name = "BAND", value_parser = clap::value_parser!(u8).range(0..=3))]
    sh: Vec<u8>,
    /// Move by X,Y,Z (negative values: --translate=-1,0,0).
    #[arg(long, value_name = "X,Y,Z", value_parser = parse_vec3, allow_hyphen_values = true)]
    translate: Vec<Vec3>,
    /// Rotate about the origin by X,Y,Z degrees: about X first, then Y, then Z.
    #[arg(long, value_name = "X,Y,Z", value_parser = parse_vec3, allow_hyphen_values = true)]
    rotate: Vec<Vec3>,
    /// Scale about the origin.
    #[arg(long, value_name = "FACTOR", value_parser = parse_scale)]
    scale: Vec<f32>,
    /// Turn the scene so what pointed along FROM points along TO: --up=-y:+z
    /// turns a COLMAP scene (−Y up) Z-up. Axes: +y -y +z -z.
    #[arg(long, value_name = "FROM:TO", value_parser = parse_up, allow_hyphen_values = true)]
    up: Vec<(UpAxis, UpAxis)>,
    /// Move the center of the bulk of the splats to the origin (far-off
    /// floaters don't count).
    // Not a counted flag: clap records only one position for those. As a
    // value-less option each `--center` adds a value, with its position.
    #[arg(long, action = ArgAction::Append, num_args = 0, default_missing_value = "true")]
    center: Vec<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    Decimate(Budget),
    Sh(u8),
    Translate(Vec3),
    Rotate(Vec3),
    Scale(f32),
    Up(UpAxis, UpAxis),
    Center,
}

impl StepArgs {
    /// The steps in the order given. clap collects each option's values in a
    /// list of their own, so the order between options is lost in `self`;
    /// `indices_of` says where on the command line each value was.
    pub(crate) fn ordered(&self, matches: &ArgMatches) -> Vec<Step> {
        let mut steps: Vec<(usize, Step)> = Vec::new();
        // A closure that captures `steps` mutably: while it's alive nothing
        // else may touch `steps`, so it's dropped before the sort below.
        let mut add = |id: &str, values: Vec<Step>| {
            if let Some(indices) = matches.indices_of(id) {
                steps.extend(indices.zip(values));
            }
        };
        add(
            "decimate",
            self.decimate.iter().map(|&b| Step::Decimate(b)).collect(),
        );
        add("sh", self.sh.iter().map(|&b| Step::Sh(b)).collect());
        add(
            "translate",
            self.translate.iter().map(|&v| Step::Translate(v)).collect(),
        );
        add(
            "rotate",
            self.rotate.iter().map(|&v| Step::Rotate(v)).collect(),
        );
        add(
            "scale",
            self.scale.iter().map(|&f| Step::Scale(f)).collect(),
        );
        add("up", self.up.iter().map(|&(a, b)| Step::Up(a, b)).collect());
        add("center", vec![Step::Center; self.center.len()]);
        steps.sort_by_key(|&(index, _)| index);
        steps.into_iter().map(|(_, step)| step).collect()
    }
}

/// Settings that steps share, from options outside the steps.
pub(crate) struct Options {
    pub color_detail: f32,
    pub quiet: bool,
}

impl Step {
    /// Applies the step to `doc`, returning what it did, for the log.
    pub(crate) fn apply(&self, doc: &mut Document, options: &Options) -> String {
        match *self {
            Self::Decimate(budget) => decimate(doc, budget, options),
            Self::Sh(band) => {
                for layer in 0..doc.layers().len() {
                    let l = &doc.layers()[layer];
                    if !l.is_mesh() && !l.removed {
                        let keep = band;
                        apply(doc, "Reduce SH", Edit::ReduceSh { layer, keep });
                    }
                }
                format!("SH reduced to band {band}")
            }
            Self::Translate(offset) => {
                move_scene(
                    doc,
                    SceneMove {
                        translation: offset,
                        ..still()
                    },
                );
                format!("moved by {}", vec3(offset))
            }
            Self::Rotate(degrees) => {
                let r = degrees * std::f32::consts::PI / 180.0;
                // glam's ZYX order is Rz · Ry · Rx: X turns first.
                let rotation = Quat::from_euler(EulerRot::ZYX, r.z, r.y, r.x);
                move_scene(
                    doc,
                    SceneMove {
                        rotation,
                        ..still()
                    },
                );
                format!("rotated by {}°", vec3(degrees))
            }
            Self::Scale(factor) => {
                move_scene(doc, SceneMove::scale_about(Vec3::ZERO, factor));
                format!("scaled by {factor}")
            }
            Self::Up(from, to) => {
                // `to_y_up` takes an axis to +Y; undoing `to`'s takes +Y on to `to`.
                let rotation = to.to_y_up().inverse() * from.to_y_up();
                move_scene(
                    doc,
                    SceneMove {
                        rotation,
                        ..still()
                    },
                );
                format!("turned {} up to {} up", axis_name(from), axis_name(to))
            }
            Self::Center => match scene::bulk(doc) {
                Some((center, _)) => {
                    move_scene(
                        doc,
                        SceneMove {
                            translation: -center,
                            ..still()
                        },
                    );
                    format!("centered (moved by {})", vec3(-center))
                }
                None => "nothing to center".into(),
            },
        }
    }
}

/// Applies `edit`, made against `doc` as it is. There's no undo here: what
/// it keeps for undo goes once it's applied.
fn apply(doc: &mut Document, name: &str, edit: Edit) {
    let named = Named::new(name, edit, doc);
    if let Err(e) = History::default().apply(doc, named) {
        panic!("{name} doesn't fit the document: {e}");
    }
}

fn still() -> SceneMove {
    SceneMove {
        rotation: Quat::IDENTITY,
        scale: 1.0,
        translation: Vec3::ZERO,
    }
}

/// Moves every layer (as Level Scene does): the move goes into the layer
/// transforms, which are baked into the splats on export.
fn move_scene(doc: &mut Document, scene_move: SceneMove) {
    apply(doc, "Move Scene", Edit::MoveScene { scene_move });
}

fn decimate(doc: &mut Document, budget: Budget, options: &Options) -> String {
    let Some(source) = DecimateSource::gather(doc) else {
        return "no splats to decimate".into();
    };
    let settings = DecimateSettings {
        budget,
        color_detail: options.color_detail,
    };
    let result = with_progress("decimating", options.quiet, |progress| {
        source.decimate(&settings, progress)
    });
    // Nothing cancels `progress`.
    let command = result.expect("decimation was cancelled");
    let (before, after) = (command.decimated(), command.kept());
    if before == after {
        return format!("{} splats already within the budget", scene::count(before));
    }
    apply(doc, "Decimate", command.edit());
    format!(
        "decimated {} splats to {}",
        scene::count(before),
        scene::count(after)
    )
}

/// Runs `work`, showing its progress on the terminal (unless `quiet`, or
/// stderr goes to a file) from a second thread.
#[expect(clippy::disallowed_methods, reason = "gwcli runs only on the desktop")]
fn with_progress<T>(label: &str, quiet: bool, work: impl FnOnce(&Progress) -> T) -> T {
    let progress = Progress::default();
    if quiet || !std::io::stderr().is_terminal() {
        return work(&progress);
    }
    let done = AtomicBool::new(false);
    // Scoped threads may borrow from this function (`progress`, `done`):
    // `scope` waits for them before returning, so the borrows can't dangle.
    std::thread::scope(|s| {
        let shower = s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                eprint!("\r{label}… {:3.0} %", progress.fraction() * 100.0);
                std::thread::park_timeout(Duration::from_millis(250));
            }
            eprint!("\r{:width$}\r", "", width = label.len() + 10);
        });
        let out = work(&progress);
        done.store(true, Ordering::Relaxed);
        shower.thread().unpark();
        out
    })
}

/// Times `f`, for the log.
pub(crate) fn timed<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let out = f();
    (out, start.elapsed())
}

fn vec3(v: Vec3) -> String {
    format!("{},{},{}", v.x, v.y, v.z)
}

fn axis_name(axis: UpAxis) -> &'static str {
    match axis {
        UpAxis::PosY => "+Y",
        UpAxis::NegY => "−Y",
        UpAxis::PosZ => "+Z",
        UpAxis::NegZ => "−Z",
    }
}

fn parse_budget(s: &str) -> Result<Budget, String> {
    let s: String = s.chars().filter(|c| !matches!(c, '_' | ',')).collect();
    if let Some(share) = s.strip_suffix('%') {
        let share: f32 = share
            .parse()
            .map_err(|_| format!("not a percentage: {s}"))?;
        if !(0.0..=100.0).contains(&share) {
            return Err("a share is between 0% and 100%".into());
        }
        return Ok(Budget::Share(share / 100.0));
    }
    let (number, factor) = match s.char_indices().last() {
        Some((i, 'k' | 'K')) => (&s[..i], 1e3),
        Some((i, 'm' | 'M')) => (&s[..i], 1e6),
        _ => (s.as_str(), 1.0),
    };
    let count: f64 = number
        .parse()
        .map_err(|_| format!("expected a count (1000000, 1.5M, 250k) or a share (50%), not {s}"))?;
    if count < 1.0 {
        return Err("keep at least one splat".into());
    }
    Ok(Budget::Count((count * factor).round() as usize))
}

fn parse_vec3(s: &str) -> Result<Vec3, String> {
    let parts: Vec<f32> = s
        .split(',')
        .map(|p| p.trim().parse::<f32>())
        .collect::<Result<_, _>>()
        .map_err(|_| format!("expected three numbers X,Y,Z, not {s}"))?;
    match parts[..] {
        [x, y, z] if parts.iter().all(|v| v.is_finite()) => Ok(Vec3::new(x, y, z)),
        _ => Err(format!("expected three numbers X,Y,Z, not {s}")),
    }
}

fn parse_scale(s: &str) -> Result<f32, String> {
    match s.parse::<f32>() {
        Ok(f) if f.is_finite() && f > 0.0 => Ok(f),
        _ => Err(format!("expected a positive number, not {s}")),
    }
}

fn parse_axis(s: &str) -> Result<UpAxis, String> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "+y" | "y" => UpAxis::PosY,
        "-y" => UpAxis::NegY,
        "+z" | "z" => UpAxis::PosZ,
        "-z" => UpAxis::NegZ,
        // `UpAxis` only has the axes scenes come with; X-up needs --rotate.
        _ => return Err(format!("expected one of +y -y +z -z, not {s}")),
    })
}

fn parse_up(s: &str) -> Result<(UpAxis, UpAxis), String> {
    let (from, to) = s
        .split_once(':')
        .ok_or_else(|| format!("expected FROM:TO (like -y:+z), not {s}"))?;
    Ok((parse_axis(from)?, parse_axis(to)?))
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, FromArgMatches, Parser};

    use super::*;

    #[derive(Parser)]
    struct Steps {
        #[command(flatten)]
        steps: StepArgs,
    }

    fn parse(args: &[&str]) -> Vec<Step> {
        let matches = Steps::command()
            .try_get_matches_from(std::iter::once("test").chain(args.iter().copied()))
            .unwrap();
        Steps::from_arg_matches(&matches)
            .unwrap()
            .steps
            .ordered(&matches)
    }

    #[test]
    fn steps_keep_their_command_line_order() {
        let steps = parse(&[
            "--sh",
            "1",
            "--center",
            "--decimate",
            "50%",
            "--translate=-1,0,2",
            "--sh",
            "0",
            "--up",
            "-y:+z",
            "--center",
        ]);
        assert_eq!(
            steps,
            [
                Step::Sh(1),
                Step::Center,
                Step::Decimate(Budget::Share(0.5)),
                Step::Translate(Vec3::new(-1.0, 0.0, 2.0)),
                Step::Sh(0),
                Step::Up(UpAxis::NegY, UpAxis::PosZ),
                Step::Center,
            ]
        );
    }

    #[test]
    fn budgets_take_counts_suffixes_and_shares() {
        assert_eq!(parse_budget("1000000"), Ok(Budget::Count(1_000_000)));
        assert_eq!(parse_budget("1_000_000"), Ok(Budget::Count(1_000_000)));
        assert_eq!(parse_budget("1.5M"), Ok(Budget::Count(1_500_000)));
        assert_eq!(parse_budget("250k"), Ok(Budget::Count(250_000)));
        assert_eq!(parse_budget("25%"), Ok(Budget::Share(0.25)));
        assert!(parse_budget("150%").is_err());
        assert!(parse_budget("0").is_err());
        assert!(parse_budget("lots").is_err());
    }

    #[test]
    fn up_turns_the_from_axis_onto_the_to_axis() {
        for from in UpAxis::ALL {
            for to in UpAxis::ALL {
                let rotation = to.to_y_up().inverse() * from.to_y_up();
                let axis = |a: UpAxis| a.to_y_up().inverse() * Vec3::Y;
                assert!((rotation * axis(from)).abs_diff_eq(axis(to), 1e-5));
            }
        }
    }
}
