//! Converts between splat formats by file extension:
//! `cargo run --release -p gw-io --example convert -- in.spz out.ply`

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output] = args.as_slice() else {
        eprintln!("usage: convert <input> <output>");
        std::process::exit(2);
    };
    let t = std::time::Instant::now();
    let data = std::fs::read(input).expect("read input");
    let imported = gw_io::read_any(input, &data).expect("parse input");
    println!(
        "read {} splats in {:.2?}",
        imported.cloud.len(),
        t.elapsed()
    );
    let format =
        gw_io::Format::from_name(output).expect("output extension: .ply, .spz, .splat or .sog");
    let t = std::time::Instant::now();
    let file = std::fs::File::create(output).expect("create output");
    let mut out = std::io::BufWriter::new(file);
    gw_io::write(format, &imported.cloud, imported.antialiased, &mut out).expect("write");
    drop(out);
    let size = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    println!(
        "wrote {output} ({:.1} MB) in {:.2?}",
        size as f64 / 1e6,
        t.elapsed()
    );
}
