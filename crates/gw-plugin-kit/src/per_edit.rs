//! [`PerEdit`]: a value worked out from the document, kept until it changes.

use gw_core::Document;
use gw_core::mesh::Id;

/// A value worked out from the document, kept until the document changes:
/// another one is open, or this one was edited (its revision moved on). For
/// counts, areas and checks that a panel shows every frame but that take a
/// pass over every splat or triangle to work out. `K` is whatever else the
/// value depends on, such as a layer's index (`()` if nothing); a different
/// one works it out again too.
pub struct PerEdit<V, K = ()> {
    kept: Option<((Id, u64), K, V)>,
}

// By hand: derived, it would ask `V` and `K` to be `Default` too.
impl<V, K> Default for PerEdit<V, K> {
    fn default() -> Self {
        Self { kept: None }
    }
}

impl<V, K: PartialEq> PerEdit<V, K> {
    /// The value for `doc` and `key`: the one kept, or what `work` returns
    /// if `doc` changed (or `key` differs) since it was worked out.
    pub fn get(&mut self, doc: &Document, key: K, work: impl FnOnce() -> V) -> &V {
        let at = (doc.id(), doc.revision());
        let fresh = matches!(&self.kept, Some((a, k, _)) if *a == at && *k == key);
        if !fresh {
            self.kept = None;
        }
        // `get_or_insert_with` hands back the value inside, so the borrow
        // checker sees one path that returns a reference into `self`.
        let (_, _, value) = self.kept.get_or_insert_with(|| (at, key, work()));
        value
    }

    /// Forgets the value, so the next [`get`](Self::get) works it out again.
    pub fn clear(&mut self) {
        self.kept = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Worked out once per revision and key, again after an edit or for
    /// another key.
    #[test]
    fn worked_out_again_after_an_edit_or_for_another_key() {
        let mut doc = Document::new(gw_core::SplatCloud::default(), "layer");
        let mut kept = PerEdit::<u32, usize>::default();
        let mut runs = 0;
        let mut get = |doc: &Document, key| {
            *kept.get(doc, key, || {
                runs += 1;
                runs
            })
        };
        assert_eq!(get(&doc, 0), 1);
        assert_eq!(get(&doc, 0), 1);
        assert_eq!(get(&doc, 1), 2);
        doc.set_units_per_meter(Some(2.0));
        assert_eq!(get(&doc, 1), 3);
    }
}
