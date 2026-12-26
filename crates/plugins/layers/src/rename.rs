//! Renaming a row in its place: one editor for the four kinds of row the
//! panel lists (layers, measurements, saved views and camera paths).

use gw_plugin_api::EditorContext;
use gw_plugin_api::gw_core::{Document, LayerChange};
use gw_plugin_kit::form::Form;

use crate::LayersPanel;

/// The kinds of row that are renamed in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    Layer,
    Measurement,
    View,
    Path,
}

impl Row {
    /// What the name field shows while it's empty.
    fn hint(self) -> &'static str {
        match self {
            Self::Layer => "Layer name",
            Self::Measurement => "Measurement name",
            Self::View => "View name",
            Self::Path => "Path name",
        }
    }
}

/// A row being renamed, and the name typed so far.
pub(crate) struct Renaming {
    row: Row,
    index: usize,
    name: String,
}

impl LayersPanel {
    /// The name being typed for row `index` of kind `row`, if it's being
    /// renamed: returns whether it is.
    pub(crate) fn rename_line(
        &mut self,
        form: &mut Form,
        ctx: &mut EditorContext<'_>,
        row: Row,
        index: usize,
    ) -> bool {
        let Some(renaming) = self
            .renaming
            .as_mut()
            .filter(|r| r.row == row && r.index == index)
        else {
            return false;
        };
        let field = form
            .text_input("", &mut renaming.name)
            .placeholder(row.hint())
            .focused()
            .full_width();
        if field.entered() {
            Self::rename(ctx, row, index, &renaming.name);
            self.renaming = None;
        } else if field.cancelled() {
            self.renaming = None;
        }
        true
    }

    /// Starts renaming row `index` of kind `row`, from the name it has.
    pub(crate) fn start_rename(&mut self, doc: &Document, row: Row, index: usize) {
        let name = match row {
            Row::Layer => doc.layers().get(index).map(|l| l.name.clone()),
            Row::Measurement => doc.measurements().get(index).map(|m| m.name.clone()),
            Row::View => doc.views().get(index).map(|v| v.name.clone()),
            Row::Path => doc.paths().get(index).map(|p| p.name.clone()),
        };
        self.renaming = name.map(|name| Renaming { row, index, name });
    }

    /// Names row `index` of kind `row` `name`, trimmed; a blank name
    /// changes nothing.
    fn rename(ctx: &mut EditorContext<'_>, row: Row, index: usize, name: &str) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        match row {
            Row::Layer => Self::change_layer(ctx, index, "Rename Layer", LayerChange::Name(name)),
            Row::Measurement => {
                Self::change_measurement(ctx, index, "Rename Measurement", |m| m.name = name);
            }
            Row::View => Self::change_view(ctx, index, "Rename View", |v| v.name = name),
            Row::Path => Self::change_path(ctx, index, "Rename Path", |p| p.name = name),
        }
    }
}
