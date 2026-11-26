//! Describe the Scene: what the document says of its layers and its
//! splats' states, read in chunks, in the status bar. A menu item, and the
//! same in a job, which reads the copy of the document a job is lent.

use gausswerk_plugin::host::{LayerKind, SplatState};
use gausswerk_plugin::prelude::*;

/// The layers (each with its kind, splat count and whether it's shown),
/// the active one and where its origin is, the splats hidden, locked and
/// deleted, and the scene's scale.
pub(crate) fn describe(doc: &Document) -> Vec<Action> {
    let layers = doc.layers();
    let mut counts = vec![0u32; layers.len()];
    let (mut hidden, mut locked, mut deleted) = (0, 0, 0);
    for (start, count) in chunks(doc.splat_count()) {
        for state in doc.states(start, count) {
            hidden += u32::from(state.contains(SplatState::HIDDEN));
            locked += u32::from(state.contains(SplatState::LOCKED));
            deleted += u32::from(state.contains(SplatState::DELETED));
        }
        for layer in doc.layer_of(start, count) {
            if let Some(n) = counts.get_mut(layer as usize) {
                *n += 1;
            }
        }
    }
    let listed: Vec<String> = layers
        .iter()
        .zip(&counts)
        .filter(|(l, _)| !l.removed)
        .map(|(l, n)| {
            let what = match l.kind {
                LayerKind::Splats => format!("{n} splats"),
                LayerKind::Meshes => "meshes".into(),
            };
            let shown = if l.visible { "" } else { ", hidden" };
            format!("{} ({what}{shown})", l.name)
        })
        .collect();
    let active = match layers.get(doc.active_layer() as usize) {
        // The translation is the matrix's last column.
        Some(l) => format!("{} at {:?}", l.name, &l.transform[12..15]),
        None => "none".into(),
    };
    let scale = match doc.units_per_meter() {
        Some(units) => format!("{units} units a meter"),
        None => "scale unknown".into(),
    };
    vec![Action::Status(format!(
        "{}; active: {active}; {hidden} hidden, {locked} locked, {deleted} deleted; {scale}",
        listed.join(", ")
    ))]
}
