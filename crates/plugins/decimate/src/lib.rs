//! Decimate: fewer splats that look as close to the original as possible,
//! by merging neighbouring ones (see `gw_op_decimate`), then training
//! what's kept against views of the splats before merging ([`refine`], on
//! the GPU, which the app runs: `SplatRefine`).

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod refine;

use gw_core::maths::format_count;
use gw_core::progress::Progress;
use gw_op_decimate::{Budget, DecimateSettings, DecimateSource, DecimateSplats, Layout, Originals};
use gw_plugin_headless::glam::Vec3;
use gw_plugin_headless::serde::{Deserialize, Serialize};
use gw_plugin_headless::views::RefineSettings;
use gw_plugin_headless::{
    BarButton, Check, Command, CommandAbout, CommandInput, CommandPlace, HeadlessPlugin,
    HeadlessRegistry, JobError, JobOutput, Message, Param, ParamChoice, ParamKind, ParamRange,
    ParamValues, Refined, Role, Run, SplatRefine, When, from_values, gw_core, to_values,
};

use self::refine::LayerInfo;

/// The Decimate plugin.
pub struct DecimatePlugin;

/// The plugin, as the app and `gwcli` register it: the app's build script
/// calls `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl HeadlessPlugin {
    DecimatePlugin
}

impl HeadlessPlugin for DecimatePlugin {
    fn id(&self) -> &str {
        "gausswerk.decimate"
    }

    fn name(&self) -> &str {
        "Decimate"
    }

    fn register(&self, registry: &mut HeadlessRegistry) {
        registry.register_command(Decimate);
    }
}

/// The values of Decimate's parameters ([`PARAMS`] says what each is).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "gw_plugin_headless::serde")]
struct Settings {
    keep: Keep,
    percent: f32,
    count: usize,
    color_detail: f32,
    refine: bool,
    all_layers: bool,
    refine_steps: usize,
    view_size: u32,
}

/// What the budget is given as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "gw_plugin_headless::serde", rename_all = "lowercase")]
enum Keep {
    Percent,
    Count,
}

impl Default for Settings {
    fn default() -> Self {
        let refine = RefineSettings::default();
        Self {
            keep: Keep::Percent,
            percent: 50.0,
            count: 1_000_000,
            color_detail: DecimateSettings::default().color_detail,
            refine: true,
            all_layers: false,
            refine_steps: refine.steps,
            view_size: refine.view_size,
        }
    }
}

impl Settings {
    fn budget(&self) -> Budget {
        match self.keep {
            Keep::Percent => Budget::Share(self.percent / 100.0),
            Keep::Count => Budget::Count(self.count),
        }
    }
}

const PARAMS: &[Param<'_>] = &[
    Param::new(
        "keep",
        "Keep",
        ParamKind::Choice(&[
            ParamChoice {
                id: "percent",
                name: "Percent",
                hint: "A share of the splats decimated.",
            },
            ParamChoice {
                id: "count",
                name: "Count",
                hint: "At most this many splats.",
            },
        ]),
    ),
    Param {
        hint: "The share of the splats to keep.",
        when: Some(When::Is("keep", "percent")),
        ..Param::new(
            "percent",
            "Share",
            ParamKind::Number(ParamRange {
                logarithmic: true,
                unit: " %",
                ..ParamRange::new(0.1, 100.0)
            }),
        )
    },
    Param {
        hint: "The number of splats to end up with.",
        when: Some(When::Is("keep", "count")),
        ..Param::new(
            "count",
            "Count",
            ParamKind::Count(ParamRange::new(1.0, 1e9)),
        )
    },
    Param {
        hint: "How much color differences hold back merging: higher keeps color edges and \
               texture sharper, 0 merges by shape alone.",
        ..Param::new(
            "color_detail",
            "Color detail",
            ParamKind::Number(ParamRange::new(0.0, 4.0)),
        )
    },
    Param {
        hint: "After merging, trains the splats kept against views of the splats before \
               merging, on the GPU, so that drawn together they look like those: colors \
               (merged ones are averages), opacities and shapes settle where splats overlap, \
               and edges sharpen. The views are from all around, closer in, and from the \
               cameras of an attached capture that still see the splats. The settings are \
               under Advanced.",
        ..Param::new("refine", "Refine", ParamKind::Switch)
    },
    Param {
        hint: "With nothing selected, works on the splats of every shown layer together, \
               rather than on the active layer's. Splats only merge within their layer.",
        advanced: true,
        ..Param::new("all_layers", "All layers", ParamKind::Switch)
    },
    Param {
        hint: "Steps of training per layer, each against a fresh view: half from all around \
               and above, half from closer in, and the capture's cameras besides. A few are \
               held out to measure the result.",
        advanced: true,
        when: Some(When::On("refine")),
        ..Param::new(
            "refine_steps",
            "Refine steps",
            ParamKind::Count(ParamRange {
                logarithmic: true,
                ..ParamRange::new(50.0, 5000.0)
            }),
        )
    },
    Param {
        hint: "The views' largest size across: they're made about two pixels a splat, up to \
               this. Smaller trains faster, but splats smaller than a pixel train poorly and \
               can turn see-through.",
        advanced: true,
        when: Some(When::On("refine")),
        ..Param::new(
            "view_size",
            "View size",
            ParamKind::Count(ParamRange {
                unit: " px",
                ..ParamRange::new(128.0, 4096.0)
            }),
        )
    },
];

/// The command.
struct Decimate;

impl Command for Decimate {
    fn about(&self) -> CommandAbout<'_> {
        CommandAbout {
            icon: "arrows-in",
            description: "Reduces the number of splats while keeping the look.",
            details: "Merges neighbouring splats until the budget is met, starting with the \
                      merges that change the look least. Merged-away splats are deleted \
                      (undo brings them back). Works on the selected splats, otherwise on \
                      the active layer.",
            help: "Merges neighbouring splats down to the count or percentage you choose, \
                  while keeping the look. Refine then trains the splats that are left to \
                  look like the original.",
            keywords: &[
                "reduce", "simplify", "fewer", "compress", "lod", "count", "smaller",
            ],
            order: 10,
            // Suggested for selected splats, which it then decimates alone.
            selection_bar: Some(BarButton::new("arrows-in")),
            ..CommandAbout::new("decimate", "Decimate", CommandPlace::Panel(Role::CleanUp))
        }
    }

    fn params(&self) -> &[Param<'_>] {
        PARAMS
    }

    fn defaults(&self) -> ParamValues {
        to_values(&Settings::default())
    }

    fn check(&self, input: &CommandInput<'_>, values: &ParamValues) -> Check {
        let settings: Settings = match from_values(values) {
            Ok(settings) => settings,
            Err(why) => return Check::unless(false, &why),
        };
        let doc = input.document();
        let selected = input.counts().selected;
        let (taken, what) = if selected > 0 {
            (selected, format!("{} selected", format_count(selected)))
        } else if settings.all_layers {
            let count = doc.count_where(|i| doc.is_selectable(i));
            (count, format!("All layers: {}", format_count(count)))
        } else if let Some(layer) = input.active_splat_layer() {
            let in_layer = |i: usize| usize::from(doc.layer_of()[i]) == layer;
            let count = doc.count_where(|i| doc.is_selectable(i) && in_layer(i));
            let name = &doc.layers()[layer].name;
            (count, format!("“{name}”: {}", format_count(count)))
        } else {
            return Check::unless(false, "Pick a splat layer, or select splats.");
        };
        let target = format_count(settings.budget().target(taken));
        Check {
            outcome: format!("{what} splats → {target}"),
            ..Check::unless(taken > 1, "There's nothing to merge.")
        }
    }

    fn without_gpu(&self, values: &ParamValues) -> Option<&str> {
        let refines = from_values::<Settings>(values).is_ok_and(|s| s.refine);
        refines.then_some("refine=false")
    }

    /// Gathers the splats here (that needs the document) and merges them in
    /// the background, then has the app refine them if that's on.
    fn run(&self, input: &CommandInput<'_>, values: &ParamValues) -> Result<Run, Message> {
        let settings: Settings = from_values(values)?;
        let doc = input.document();
        let source = match input.active_splat_layer() {
            Some(layer) if !settings.all_layers => DecimateSource::gather_in(doc, layer),
            // Without a layer to work on, only the selection.
            None if !settings.all_layers && input.counts().selected == 0 => None,
            _ => DecimateSource::gather(doc),
        };
        let source = source.ok_or("There are no splats to decimate.")?;
        let refining = settings
            .refine
            .then(|| Refining::new(input, &source, &settings));
        let merge = DecimateSettings {
            budget: settings.budget(),
            color_detail: settings.color_detail,
        };
        Ok(Run::job(move |progress| {
            decimate(source, &merge, refining, progress)
        }))
    }
}

/// What a refine needs of the document.
struct Refining {
    originals: Originals,
    layers: Vec<LayerInfo>,
    settings: RefineSettings,
}

impl Refining {
    fn new(input: &CommandInput<'_>, source: &DecimateSource, settings: &Settings) -> Self {
        let doc = input.document();
        let world_up = doc.up_axis().direction();
        let layers = (0..doc.layers().len())
            .map(|layer| LayerInfo {
                layer,
                up: doc
                    .layer_matrix(layer)
                    .inverse()
                    .transform_vector3(world_up)
                    .normalize_or(Vec3::Y),
                capture: doc.layers()[layer].capture.clone(),
            })
            .collect();
        Self {
            originals: source.originals(doc),
            layers,
            settings: RefineSettings {
                steps: settings.refine_steps,
                view_size: settings.view_size,
            },
        }
    }
}

/// The job: merges `source`'s splats, then asks for the refine if there's one.
fn decimate(
    source: DecimateSource,
    settings: &DecimateSettings,
    refining: Option<Refining>,
    progress: &Progress,
) -> Result<JobOutput, JobError> {
    let merging = match refining {
        Some(_) => progress.span(0.0, 0.45),
        None => progress.span(0.0, 1.0),
    };
    let merged = source.decimate_in(settings, merging)?;
    if merged.kept() == merged.decimated() {
        return Ok(JobOutput {
            message: "Nothing to merge: already within the budget.".into(),
            ..Default::default()
        });
    }
    let Some(refining) = refining else {
        let message = merged_message(&merged, None);
        return Ok(JobOutput {
            message,
            ..JobOutput::edit("Decimate", merged.edit())
        });
    };
    let Refining {
        originals,
        layers: infos,
        settings,
    } = refining;
    let layout = originals.layout();
    let layers = merged.refine_layers(&source, &originals);
    // Only the parts' copies are needed from here on.
    drop((source, originals));
    let indices: Vec<Vec<u32>> = layers.iter().map(|l| l.indices.clone()).collect();
    let parts = layers
        .into_iter()
        .map(|l| {
            let info = infos.iter().find(|i| i.layer == l.layer);
            refine::part(l, info, settings)
        })
        .collect();
    Ok(JobOutput::refine(SplatRefine::new(
        parts,
        move |refined, _| refined_output(merged, &indices, refined, layout),
    )))
}

/// The edit a refine's `refined` splats make of `command`'s, each part's
/// kept splats being at `indices` in the document.
fn refined_output(
    command: DecimateSplats,
    indices: &[Vec<u32>],
    refined: Vec<Refined>,
    layout: Layout,
) -> Result<JobOutput, JobError> {
    let mut dropped = Vec::new();
    let mut psnr = Vec::new();
    let trained: Vec<(Vec<u32>, gw_core::SplatCloud)> = indices
        .iter()
        .zip(refined)
        .map(|(indices, r)| {
            let mut left = vec![true; indices.len()];
            for &k in &r.kept {
                left[k as usize] = false;
            }
            dropped.extend((0..indices.len()).filter(|&k| left[k]).map(|k| indices[k]));
            psnr.extend(r.psnr);
            let kept = r.kept.iter().map(|&k| indices[k as usize]).collect();
            (kept, r.splats)
        })
        .collect();
    let command = command.refined(trained, dropped, layout);
    let measured = (!psnr.is_empty()).then(|| {
        let n = psnr.len() as f64;
        let mean = |k: usize| psnr.iter().map(|p| p[k]).sum::<f64>() / n;
        [mean(0), mean(1)]
    });
    let message = merged_message(&command, measured);
    Ok(JobOutput {
        message,
        ..JobOutput::edit("Decimate", command.edit())
    })
}

/// What `command` merged, and how close a refine of it came if one did.
fn merged_message(command: &DecimateSplats, refined: Option<[f64; 2]>) -> String {
    let (before, after) = (command.decimated(), command.kept());
    let refined = refined.map_or(String::new(), |[from, to]| {
        format!(" Refined: {from:.1} → {to:.1} dB on views it wasn't trained on.")
    });
    format!(
        "Merged {} splats into {} ({:.1} %).{refined}",
        format_count(before),
        format_count(after),
        after as f64 / before as f64 * 100.0
    )
}

#[cfg(test)]
mod tests {
    use gw_core::{Document, SplatCloud};
    use gw_plugin_headless::{command_problems, command_values, values_from_text};

    use super::*;

    /// A layer of `n` splats in a row, close enough to merge.
    fn row(n: usize) -> SplatCloud {
        let mut cloud = SplatCloud::with_capacity(n, 0);
        for k in 0..n {
            cloud.positions.push([k as f32 * 0.01, 0.0, 0.0]);
            cloud.scales.push([0.05f32.ln(); 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(2.0);
            cloud.sh_dc.push([0.0; 3]);
        }
        cloud
    }

    fn values(text: &str) -> ParamValues {
        let given = values_from_text(PARAMS, text).expect(text);
        command_values(&Decimate, &given).expect(text)
    }

    #[test]
    fn its_parameters_and_defaults_agree() {
        assert_eq!(command_problems(&Decimate), Vec::<String>::new());
        assert_eq!(from_values(&values("")), Ok(Settings::default()));
    }

    #[test]
    fn it_merges_to_the_budget_without_the_gpu() {
        let doc = Document::new(row(100), "row");
        let input = CommandInput::new(&doc);
        let values = values("percent=25 refine=false");
        assert_eq!(
            Decimate.check(&input, &values).outcome,
            "“row”: 100 splats → 25"
        );
        assert_eq!(Decimate.without_gpu(&values), None);
        assert!(Decimate.without_gpu(&Decimate.defaults()).is_some());
        let Ok(Run::Job(work)) = Decimate.run(&input, &values) else {
            panic!("no job");
        };
        let output = work(&Progress::default()).expect("not cancelled");
        assert!(output.edit.is_some() && output.refine.is_none());
        assert!(output.message.starts_with("Merged 100 splats into 25"));
    }
}
