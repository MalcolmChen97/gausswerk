//! Splats as text on the clipboard, in the point lists' lines (`points.rs`):
//! Copy as Points puts the selected ones there (`copy-text`), for a
//! spreadsheet or another scene, and Paste Points, which answers the
//! platform's paste (`set-clipboard`), adds a layer of the points pasted.

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::editing::{NewLayer, add_layer};
use crate::gausswerk::plugin::splat_io::CloudBuilder;
use crate::{chunks, points, thousands};

/// Copies the selected splats, a line each.
pub(crate) fn copy(doc: &Document) -> Result<(), String> {
    let mut text = String::new();
    selected_lines(doc, |lines| {
        text.push_str(lines);
        Ok(())
    })?;
    app_control::copy_text(&text)?;
    app_control::status(&format!(
        "{} points copied",
        thousands(doc.selected_count())
    ))
}

/// Hands `out` the selected splats' lines, a chunk of splats' at a time.
pub(crate) fn selected_lines(
    doc: &Document,
    mut out: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut text = String::new();
    for (start, count) in chunks(doc.splat_count()) {
        let selected = doc.selected(start, count);
        if selected.iter().all(|word| *word == 0) {
            continue;
        }
        let (positions, colors) = (doc.positions(start, count), doc.colors(start, count));
        let positions = positions.as_chunks::<3>().0;
        let splats = positions.iter().zip(colors.as_chunks::<3>().0);
        for ((&position, &dc), _) in splats
            .zip(bits(&selected))
            .filter(|(_, selected)| *selected)
        {
            points::push_line(&mut text, position, dc);
        }
        out(&text)?;
        text.clear();
    }
    Ok(())
}

/// Adds a layer of the points pasted. The app's Paste answers the same keys, so
/// a text that isn't points is left to it, without a word.
pub(crate) fn paste() -> Result<(), String> {
    let Some(text) = app_control::pasted() else {
        return app_control::status("Copy some points, then press Ctrl+V.");
    };
    let Some(splats) = points::from_text(&text) else {
        return Ok(());
    };
    let cloud = CloudBuilder::new();
    cloud.add(&splats)?;
    add_layer(&NewLayer::new("Points"), cloud, true, "Paste Points")
}
