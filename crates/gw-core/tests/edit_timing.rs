//! Times the CPU work a selection edit costs on a big scene: building the
//! command, applying it, and the passes the app makes after every edit
//! (counts, the transform target's stats, layer counts).
//!
//! `cargo test --release -p gw-core --test edit_timing -- --ignored --nocapture`
//! (`GW_TIMING_SPLATS`, default 20M: ~60 bytes a splat with no SH rest, so
//! ~1.2 GB).

use std::time::Instant;

use glam::Mat4;
use gw_core::{
    Document, FlagSelected, History, SelectionChange, SelectionMode, SplatCloud, transform_command,
};

fn time<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = f();
    eprintln!(
        "{label:>28}: {:7.1} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    out
}

fn scene(n: usize) -> Document {
    let mut splats = SplatCloud::with_capacity(n, 0);
    for i in 0..n {
        let x = (i % 1000) as f32;
        let y = ((i / 1000) % 1000) as f32;
        let z = (i / 1_000_000) as f32;
        splats.positions.push([x, y, z]);
        splats.scales.push([-3.0; 3]);
        splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
        splats.opacities.push(1.0);
        splats.sh_dc.push([0.5; 3]);
    }
    Document::new(splats, "scene")
}

#[test]
#[ignore]
fn selection_edit_timing() {
    let n = std::env::var("GW_TIMING_SPLATS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000_000);
    let mut doc = time("build scene", || scene(n));
    let mut history = History::default();
    let hits = |from: usize, len: usize| {
        let mut mask = vec![0u32; n.div_ceil(32)];
        for i in from..(from + len).min(n) {
            mask[i / 32] |= 1 << (i % 32);
        }
        mask
    };
    // A tenth of the scene, another tenth added, then all of it.
    let rounds = [
        (0, n / 10, SelectionMode::Set),
        (n / 2, n / 10, SelectionMode::Add),
        (0, n, SelectionMode::Set),
    ];
    for (round, (from, len, mode)) in rounds.into_iter().enumerate() {
        eprintln!("round {round}");
        let hits = hits(from, len);
        let change = time("SelectionChange::from_hits", || {
            SelectionChange::from_hits("t", &doc, &hits, mode).unwrap()
        });
        time("execute", || history.execute(&mut doc, Box::new(change)));
        time("take dirty + ranges", || {
            let dirty = std::mem::take(&mut doc.dirty);
            dirty.state.ranges(n).len()
        });
        let counts = time("state_counts", || doc.state_counts());
        time("target_stats", || doc.target_stats());
        time("layer_counts", || doc.layer_counts());
        eprintln!("{} selected", counts.selected);
    }
    eprintln!("edits of the selection");
    let delta = Mat4::from_translation(glam::Vec3::X);
    let command = time("transform_command", || {
        transform_command(&doc, delta, "Move").unwrap()
    });
    time("execute transform", || history.execute(&mut doc, command));
    time("undo transform", || history.undo(&mut doc));
    let hide = time("FlagSelected::hide", || FlagSelected::hide(&doc).unwrap());
    time("execute hide", || history.execute(&mut doc, Box::new(hide)));
}
