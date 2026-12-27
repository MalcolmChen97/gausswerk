//! Times the SH band inventory and reducing layers to SH 0 on a file
//! (a project or any splat file):
//! `cargo run --release -p gw-io --example sh_bands -- scene.gwproj`

use std::time::{Duration, Instant};

use gw_core::sh_bands::ShUsage;
use gw_core::{Dirty, Document, Edit, History, Named, SplatState, Touch};

/// Runs `usage.update` until it's done: (calls, slowest call, total).
fn count(usage: &mut ShUsage, doc: &Document) -> (usize, Duration, Duration) {
    let (mut calls, mut slowest, start) = (0, Duration::ZERO, Instant::now());
    loop {
        let t = Instant::now();
        let busy = usage.update(doc);
        slowest = slowest.max(t.elapsed());
        calls += 1;
        if !busy {
            return (calls, slowest, start.elapsed());
        }
    }
}

fn report(what: &str, (calls, slowest, total): (usize, Duration, Duration)) {
    println!("{what}: {calls} updates, slowest {slowest:.2?}, total {total:.2?}");
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: sh_bands <file>");
    let t = Instant::now();
    let data = std::fs::read(&path).expect("read file");
    let mut doc = if gw_io::project::is_project(std::io::Cursor::new(&data)) {
        gw_io::project::read_project(std::io::Cursor::new(&data))
            .expect("read project")
            .document
    } else {
        let imported = gw_io::read_any(&path, &data).expect("parse file");
        Document::new(imported.cloud, "file")
    };
    drop(data);
    // A new document is all marked as changed; the renderer would take that.
    doc.take_dirty();
    println!(
        "read {} splats, {} SH rest floats each, in {:.2?}",
        doc.splats().len(),
        doc.splats().sh_rest_count(),
        t.elapsed()
    );

    let mut usage = ShUsage::default();
    report("full count", count(&mut usage, &doc));
    let layers: Vec<usize> = (0..doc.layers().len())
        .filter(|&l| !doc.layers()[l].is_mesh() && !doc.layers()[l].removed)
        .collect();
    for &l in &layers {
        let b = usage.layer(l).unwrap_or_default();
        println!(
            "  layer {l} {:?}: SH {}, {} of {} splats view-dependent, by band {:?}",
            doc.layers()[l].name,
            b.highest(),
            b.view_dependent(),
            b.total(),
            b.0
        );
    }

    // Selecting everything: a state change of every splat (recounts only).
    for s in doc.edit_states(Touch::All) {
        s.set(SplatState::SELECTED, true);
    }
    usage.mark(&doc.take_dirty());
    report("select all", count(&mut usage, &doc));

    // Splat data changed in 1 % of the splats, scattered (like painting a
    // spread-out selection): their SH is read again.
    // (Marked by hand: the data needn't really change for the count.)
    let mut dirty = Dirty::default();
    for i in (0..doc.splats().len()).step_by(100) {
        dirty.splats.mark(i);
    }
    usage.mark(&dirty);
    report("1 % scattered edit", count(&mut usage, &doc));

    // A small local edit: 1000 neighbouring splats.
    let mut dirty = Dirty::default();
    dirty.splats.mark_range(5_000_000..5_001_000);
    usage.mark(&dirty);
    report("1000 splats edited", count(&mut usage, &doc));

    // Reduce every splat layer to SH 0, then undo it all.
    let mut history = History::default();
    for &l in &layers {
        let t = Instant::now();
        let reduce = Named::new("Reduce SH", Edit::ReduceSh { layer: l, keep: 0 }, &doc);
        history.apply(&mut doc, reduce).expect("a splat layer");
        println!(
            "reduce layer {l} to SH 0: {:.2?}, layout now {} floats",
            t.elapsed(),
            doc.splats().sh_rest_count()
        );
    }
    usage.mark(&doc.take_dirty());
    report("count after reducing", count(&mut usage, &doc));
    let t = Instant::now();
    while history.undo(&mut doc) {}
    println!(
        "undo all: {:.2?}, layout {} floats",
        t.elapsed(),
        doc.splats().sh_rest_count()
    );
}
