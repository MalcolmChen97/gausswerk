//! Data plugins keep in the document: per layer ([`crate::Layer::plugin_data`])
//! and for the whole scene ([`Snapshot::plugin_data`](crate::Snapshot::plugin_data)). Each value is
//! a string the plugin encodes as it likes (plain text, JSON, ...), under a
//! key that starts with the plugin's id, such as `"someone.notes/note"`.
//! Projects save it, and [`Edit::SetPluginData`](crate::Edit::SetPluginData)
//! changes it as an undoable edit.

use std::collections::BTreeMap;

use crate::{Command, Document};

/// Plugin data by key. A `BTreeMap` keeps the keys sorted, so projects save
/// them in a stable order.
pub type PluginData = BTreeMap<String, String>;

/// Where a [`SetPluginData`] edit goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DataOwner {
    /// The whole scene: [`Snapshot::plugin_data`](crate::Snapshot::plugin_data).
    Document,
    /// The layer at this index: [`crate::Layer::plugin_data`].
    Layer(usize),
}

/// Sets (or with `None`, removes) one plugin value.
pub(crate) struct SetPluginData {
    name: String,
    owner: DataOwner,
    key: String,
    value: Option<String>,
    /// What it replaced, for revert.
    old: Option<String>,
}

impl SetPluginData {
    /// The edit, named `name` in the undo history. `None` if the value is
    /// already that, or the layer doesn't exist.
    pub(crate) fn new(
        name: impl Into<String>,
        doc: &Document,
        owner: DataOwner,
        key: impl Into<String>,
        value: Option<String>,
    ) -> Option<Self> {
        let key = key.into();
        let old = data(doc, owner)?.get(&key).cloned();
        (old != value).then(|| Self {
            name: name.into(),
            owner,
            key,
            value,
            old,
        })
    }
}

fn data(doc: &Document, owner: DataOwner) -> Option<&PluginData> {
    match owner {
        DataOwner::Document => Some(doc.plugin_data()),
        DataOwner::Layer(i) => doc.layers().get(i).map(|l| &l.plugin_data),
    }
}

fn data_mut(doc: &mut Document, owner: DataOwner) -> &mut PluginData {
    match owner {
        DataOwner::Document => doc.plugin_data_mut(),
        DataOwner::Layer(i) => &mut doc.layer_mut(i).plugin_data,
    }
}

fn put(data: &mut PluginData, key: &str, value: Option<&String>) {
    match value {
        Some(v) => {
            data.insert(key.to_owned(), v.clone());
        }
        None => {
            data.remove(key);
        }
    }
}

impl Command for SetPluginData {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        put(data_mut(doc, self.owner), &self.key, self.value.as_ref());
    }

    fn revert(&mut self, doc: &mut Document) {
        put(data_mut(doc, self.owner), &self.key, self.old.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{History, SplatCloud};

    #[test]
    fn sets_and_undoes_layer_and_document_values() {
        let mut doc = Document::new(SplatCloud::with_capacity(0, 0), "a");
        let mut history = History::default();
        let note = |v: &str| Some(v.to_owned());
        let layer = DataOwner::Layer(0);

        let set = SetPluginData::new("Note", &doc, layer, "x/note", note("hi")).unwrap();
        history.execute(&mut doc, Box::new(set));
        let set = SetPluginData::new("Note", &doc, DataOwner::Document, "x/n", note("1")).unwrap();
        history.execute(&mut doc, Box::new(set));
        assert_eq!(doc.layers()[0].plugin_data["x/note"], "hi");
        assert_eq!(doc.plugin_data()["x/n"], "1");
        // The same value again changes nothing; a missing layer can't be set.
        assert!(SetPluginData::new("Note", &doc, layer, "x/note", note("hi")).is_none());
        assert!(SetPluginData::new("Note", &doc, DataOwner::Layer(5), "k", None).is_none());

        let clear = SetPluginData::new("Note", &doc, layer, "x/note", None).unwrap();
        history.execute(&mut doc, Box::new(clear));
        assert!(doc.layers()[0].plugin_data.is_empty());
        history.undo(&mut doc);
        assert_eq!(doc.layers()[0].plugin_data["x/note"], "hi");
        history.undo(&mut doc);
        history.undo(&mut doc);
        assert!(doc.layers()[0].plugin_data.is_empty() && doc.plugin_data().is_empty());
    }
}
