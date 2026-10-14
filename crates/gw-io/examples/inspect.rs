//! Prints summary statistics of splat files, e.g. to compare two exports of
//! the same scene: `cargo run --release -p gw-io --example inspect -- a.ply b.spz`

use gw_core::bounds::robust_bounds;

fn main() {
    for path in std::env::args().skip(1) {
        let t = std::time::Instant::now();
        let data = std::fs::read(&path).expect("read file");
        let imported = match gw_io::read_any(&path, &data) {
            Ok(i) => i,
            Err(e) => {
                println!("{path}: {e}");
                continue;
            }
        };
        let c = &imported.cloud;
        let n = c.len() as f64;
        let mean = |f: &dyn Fn(usize) -> f64| (0..c.len()).map(f).sum::<f64>() / n;
        let (center, radius) = robust_bounds(&c.positions).unwrap_or_default();
        println!("{path}  ({:.2?})", t.elapsed());
        println!("  splats       {}", c.len());
        println!("  SH rest      {} per splat", c.sh_rest_count);
        println!("  antialiased  {}", imported.antialiased);
        println!("  center       {center:.3}   radius {radius:.3}");
        println!(
            "  mean dc      {:.3} {:.3} {:.3}",
            mean(&|i| c.sh_dc[i][0] as f64),
            mean(&|i| c.sh_dc[i][1] as f64),
            mean(&|i| c.sh_dc[i][2] as f64)
        );
        println!(
            "  mean alpha   {:.3}",
            mean(&|i| 1.0 / (1.0 + (-c.opacities[i] as f64).exp()))
        );
        println!(
            "  mean log s   {:.3}",
            mean(&|i| c.scales[i].iter().map(|&v| v as f64).sum::<f64>() / 3.0)
        );
        // SPZ can only store log scales in [-10, 6]: this compares like with like.
        println!(
            "  ... clamped  {:.3}",
            mean(&|i| c.scales[i]
                .iter()
                .map(|&v| (v as f64).clamp(-10.0, 5.94))
                .sum::<f64>()
                / 3.0)
        );
        let up = mean(&|i| {
            // Mean |rotation axis-angle| is a cheap sanity check of quaternions.
            let [w, ..] = c.rotations[i];
            2.0 * (w.abs().min(1.0) as f64).acos()
        });
        println!("  mean angle   {up:.3} rad");
    }
}
