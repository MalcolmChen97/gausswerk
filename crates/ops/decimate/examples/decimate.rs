//! Decimates a splat file to a budget (a share like `0.1` or a count like
//! `500000`) by merging splats, and saves the result by extension:
//! `cargo run --release -p gw-op-decimate --example decimate -- in.ply out.ply 0.1`
//! Env `COLOR` sets the color detail (default 2).

use gw_core::progress::Progress;
use gw_core::{Document, History, Named};
use gw_op_decimate::{Budget, DecimateSettings, DecimateSource};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, budget] = args.as_slice() else {
        eprintln!("usage: decimate <input> <output> <share 0..1 | count>");
        std::process::exit(2);
    };
    let budget = match budget.parse::<usize>() {
        Ok(count) => Budget::Count(count),
        Err(_) => Budget::Share(budget.parse().expect("budget: a share or a count")),
    };
    let color_detail = std::env::var("COLOR")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(gw_op_decimate::DecimateSettings::default().color_detail);

    let t = std::time::Instant::now();
    let data = std::fs::read(input).expect("read input");
    let imported = gw_io::read_any(input, &data).expect("parse input");
    println!(
        "read {} splats in {:.2?}",
        imported.cloud.len(),
        t.elapsed()
    );
    let mut doc = Document::new(imported.cloud, "input");

    let t = std::time::Instant::now();
    let source = DecimateSource::gather(&doc).expect("no splats");
    println!("gathered in {:.2?}", t.elapsed());
    let t = std::time::Instant::now();
    let settings = DecimateSettings {
        budget,
        color_detail,
    };
    let command = source
        .decimate(&settings, &Progress::default())
        .expect("not cancelled");
    println!(
        "decimated {} → {} splats in {:.2?}",
        command.decimated(),
        command.kept(),
        t.elapsed()
    );
    let t = std::time::Instant::now();
    let named = Named::new("Decimate", command.edit(), &doc);
    History::default()
        .apply(&mut doc, named)
        .expect("the decimation fits the document");
    println!("applied in {:.2?}", t.elapsed());

    let format =
        gw_io::Format::from_name(output).expect("output extension: .ply, .spz, .splat or .sog");
    let cloud = gw_core::layer::flatten(&doc);
    let file = std::fs::File::create(output).expect("create output");
    let mut out = std::io::BufWriter::new(file);
    gw_io::write(format, &cloud, imported.antialiased, &mut out).expect("write");
    println!("wrote {} splats to {output}", cloud.len());
}
