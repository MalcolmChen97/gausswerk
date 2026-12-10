//! `gwcli info`: what files hold.

use gw_core::Document;
use gw_core::sh_bands::layer_bands;
use serde_json::{Value, json};

use crate::run::expand;
use crate::scene::{self, Scene, count};

#[derive(clap::Args)]
pub(crate) struct InfoArgs {
    /// Splat files (.ply, .spz, .splat, .sog, .ksplat, .glb) or projects
    /// (.gwproj). Wildcards are expanded: "scans/*.ply".
    #[arg(required = true)]
    inputs: Vec<String>,
    /// Print JSON (an array with one object per file), for scripts.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: &InfoArgs) -> Result<(), String> {
    let mut failed = 0;
    let mut all = Vec::new();
    for path in expand(&args.inputs)? {
        match scene::read(&path) {
            Ok(scene) => {
                let info = describe(&scene);
                if args.json {
                    all.push(info);
                } else {
                    print(&info);
                }
            }
            Err(e) => {
                eprintln!("error: {e}");
                failed += 1;
            }
        }
    }
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&all).expect("JSON values serialize")
        );
    }
    match failed {
        0 => Ok(()),
        1 => Err("a file could not be read".into()),
        n => Err(format!("{n} files could not be read")),
    }
}

/// What `scene` holds, as JSON (printed as is with `--json`, or as text).
fn describe(scene: &Scene) -> Value {
    let doc = &scene.document;
    let bands = layer_bands(doc);
    let (_, bounds) = scene::world_positions(doc, usize::MAX);
    let bulk = scene::bulk(doc);
    let layers: Vec<Value> = doc
        .layer_order()
        .iter()
        .copied()
        .filter(|&l| !doc.layers()[l].removed)
        .map(|l| {
            let layer = &doc.layers()[l];
            json!({
                "name": layer.name,
                "kind": if layer.is_mesh() { "mesh" } else { "splats" },
                "visible": layer.visible,
                "splats": drawn_in(doc, l),
                "sh_band": bands[l],
                "cropped": layer.crop.as_ref().is_some_and(|c| c.is_on()),
            })
        })
        .collect();
    let size = std::fs::metadata(&scene.path).map_or(0, |m| m.len());
    json!({
        "path": scene.path.display().to_string(),
        "kind": scene.kind,
        "bytes": size,
        "splats": (0..doc.splats().len()).filter(|&i| doc.is_drawn(i)).count(),
        "sh_band": bands.iter().copied().max().unwrap_or(0),
        "antialiased": scene.antialiased,
        "bounds": bounds.map(|(lo, hi)| json!({ "min": lo.to_array(), "max": hi.to_array() })),
        "bulk": bulk.map(|(c, r)| json!({ "center": c.to_array(), "radius": r })),
        "units_per_meter": doc.units_per_meter(),
        "layers": layers,
    })
}

/// The drawn splats of layer `layer`.
fn drawn_in(doc: &Document, layer: usize) -> usize {
    (0..doc.splats().len())
        .filter(|&i| usize::from(doc.layer_of()[i]) == layer && doc.is_drawn(i))
        .count()
}

fn print(info: &Value) {
    let num = |v: &Value| v.as_u64().unwrap_or(0) as usize;
    let point = |v: &Value| {
        let c: Vec<String> = (0..3)
            .map(|k| format!("{:.3}", v[k].as_f64().unwrap_or(0.0)))
            .collect();
        format!("({})", c.join(", "))
    };
    println!(
        "{}  ({}, {})",
        info["path"].as_str().unwrap_or_default(),
        info["kind"].as_str().unwrap_or_default(),
        bytes(info["bytes"].as_u64().unwrap_or(0))
    );
    println!(
        "  splats    {}   SH band {}   anti-aliased: {}",
        count(num(&info["splats"])),
        info["sh_band"],
        if info["antialiased"] == true {
            "yes"
        } else {
            "no"
        }
    );
    if let Some(b) = info["bounds"].as_object() {
        println!("  bounds    {} … {}", point(&b["min"]), point(&b["max"]));
    }
    if let Some(b) = info["bulk"].as_object() {
        println!(
            "  bulk      center {}, radius {:.3}",
            point(&b["center"]),
            b["radius"].as_f64().unwrap_or(0.0)
        );
    }
    if let Some(units) = info["units_per_meter"].as_f64() {
        println!("  units     {units} per meter");
    }
    let layers = info["layers"].as_array().map_or(&[][..], Vec::as_slice);
    // A plain file's one layer says nothing new.
    if layers.len() > 1 || info["kind"] == "Gausswerk project" {
        println!("  layers");
        for layer in layers {
            let mut notes = Vec::new();
            if layer["kind"] == "mesh" {
                notes.push("mesh".to_owned());
            } else {
                notes.push(format!("{} splats", count(num(&layer["splats"]))));
                notes.push(format!("SH band {}", layer["sh_band"]));
            }
            if layer["visible"] == false {
                notes.push("hidden".into());
            }
            if layer["cropped"] == true {
                notes.push("cropped".into());
            }
            println!(
                "    {:<20} {}",
                layer["name"].as_str().unwrap_or_default(),
                notes.join(", ")
            );
        }
    }
}

fn bytes(n: u64) -> String {
    match n {
        0..1_000_000 => format!("{:.1} kB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}
