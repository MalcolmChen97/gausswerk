//! Setting splats' values from buffers: [`Edit::SetSplats`](crate::Edit::SetSplats)
//! and [`Edit::RewriteSplats`](crate::Edit::RewriteSplats).

use crate::{Command, Document, EditError, SplatCloud, convert_sh_rest};

/// New values for some splats, a list per kind of value, stored as
/// [`SplatCloud`] stores them (positions and rotations in their layer's
/// space, log-scales, opacities before the sigmoid). `None` keeps that kind
/// as it is; a list holds a value per splat the edit names, in that order.
/// Built with `..Default::default()`, so that a kind added later needs no
/// change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SplatValues {
    pub positions: Option<Vec<[f32; 3]>>,
    pub scales: Option<Vec<[f32; 3]>>,
    /// Normalized when applied; one of zero length is refused.
    pub rotations: Option<Vec<[f32; 4]>>,
    pub opacities: Option<Vec<f32>>,
    pub sh_dc: Option<Vec<[f32; 3]>>,
    /// `sh_rest_count` per splat, laid out as [`SplatCloud::sh_rest`]:
    /// cut or padded with zeros to the document's count.
    pub sh_rest: Option<Vec<f32>>,
    pub sh_rest_count: usize,
}

/// Sets the values of some splats; undo puts back what they were.
pub(crate) struct SetSplats {
    name: String,
    /// The splats it sets, each once, in order.
    indices: Vec<u32>,
    before: SplatCloud,
    after: SplatCloud,
}

impl SetSplats {
    /// For the selectable splats among `splats`, made against `doc`;
    /// `None` if it changes nothing.
    pub(crate) fn new(
        name: &str,
        doc: &Document,
        splats: &[u32],
        values: SplatValues,
    ) -> Result<Option<Self>, EditError> {
        Self::of(name, doc, splats, values, |i| doc.is_selectable(i))
    }

    /// For the splats among `splats` that aren't deleted, whatever else
    /// their state; `None` if it changes nothing.
    pub(crate) fn rewrite(
        name: &str,
        doc: &Document,
        splats: &[u32],
        values: SplatValues,
    ) -> Result<Option<Self>, EditError> {
        let kept = |i: usize| !doc.states()[i].has(crate::SplatState::DELETED);
        Self::of(name, doc, splats, values, kept)
    }

    /// For the splats among `splats` that `set` takes.
    fn of(
        name: &str,
        doc: &Document,
        splats: &[u32],
        values: SplatValues,
        set: impl Fn(usize) -> bool,
    ) -> Result<Option<Self>, EditError> {
        let values = checked(values, splats.len())?;
        let len = doc.splats().len();
        if let Some(&bad) = splats.iter().find(|&&i| i as usize >= len) {
            return Err(EditError::NoSplat(bad));
        }
        // Each splat with where its values are, the last of those for a
        // splat named twice.
        let mut at: Vec<(u32, usize)> = (0..splats.len())
            .map(|k| (splats[k], k))
            .filter(|&(i, _)| set(i as usize))
            .collect();
        at.sort_unstable();
        at.reverse();
        at.dedup_by_key(|(i, _)| *i);
        at.reverse();
        let indices: Vec<u32> = at.iter().map(|&(i, _)| i).collect();
        let before = doc.splats().subset(&indices);
        let mut after = before.clone();
        let n = after.sh_rest_count;
        for (row, &(_, k)) in at.iter().enumerate() {
            if let Some(p) = &values.positions {
                after.positions[row] = p[k];
            }
            if let Some(s) = &values.scales {
                after.scales[row] = s[k];
            }
            if let Some(r) = &values.rotations {
                after.rotations[row] = r[k];
            }
            if let Some(o) = &values.opacities {
                after.opacities[row] = o[k];
            }
            if let Some(c) = &values.sh_dc {
                after.sh_dc[row] = c[k];
            }
            if let Some(rest) = &values.sh_rest {
                let m = values.sh_rest_count;
                let dst = &mut after.sh_rest[row * n..(row + 1) * n];
                dst.iter_mut()
                    .zip(convert_sh_rest(&rest[k * m..(k + 1) * m], n))
                    .for_each(|(d, s)| *d = s);
            }
        }
        Ok((after != before).then(|| Self {
            name: name.into(),
            indices,
            before,
            after,
        }))
    }
}

/// The splats a run of [`SetSplats`] set, one after another, each kept
/// once ([`crate::History::apply_merged`]): as it was before the first set
/// it, and as the last left it.
pub(crate) struct SetSplatsRun {
    name: String,
    /// The splats set, each once, in the order they were first set.
    indices: Vec<u32>,
    /// Which splats `indices` holds, a bit each.
    seen: Vec<u64>,
    before: SplatCloud,
    /// Their values as the run left them, taken when it's reverted: while
    /// it's applied, the document holds them.
    after: Option<SplatCloud>,
}

impl SetSplatsRun {
    pub(crate) fn new(first: SetSplats) -> Self {
        let mut run = Self {
            name: first.name.clone(),
            indices: Vec::new(),
            seen: Vec::new(),
            before: SplatCloud::with_capacity(0, first.before.sh_rest_count),
            after: None,
        };
        run.absorb(first);
        run
    }

    /// Takes in `set`, applied right after the run: its splats the run
    /// hadn't set yet join it with their values from before.
    pub(crate) fn absorb(&mut self, set: SetSplats) {
        self.after = None;
        let rows: Vec<u32> = (0..set.indices.len() as u32)
            .filter(|&row| self.mark(set.indices[row as usize]))
            .collect();
        self.indices
            .extend(rows.iter().map(|&row| set.indices[row as usize]));
        self.before.append(&set.before.subset(&rows));
    }

    /// How many splats it holds.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.indices.len()
    }

    /// Marks splat `i` as set: whether it wasn't yet.
    fn mark(&mut self, i: u32) -> bool {
        let (word, bit) = (i as usize / 64, 1u64 << (i % 64));
        if word >= self.seen.len() {
            self.seen.resize(word + 1, 0);
        }
        let new = self.seen[word] & bit == 0;
        self.seen[word] |= bit;
        new
    }
}

impl Command for SetSplatsRun {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        // Only ever applied again after a revert, which took `after`.
        if let Some(after) = &self.after {
            doc.edit_splats(&self.indices[..])
                .splats
                .set_subset(&self.indices, after);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        if self.after.is_none() {
            self.after = Some(doc.splats().subset(&self.indices));
        }
        doc.edit_splats(&self.indices[..])
            .splats
            .set_subset(&self.indices, &self.before);
    }
}

/// `values` if each list it holds has a value per splat of `n`, all
/// finite, its rotations normalized.
fn checked(mut values: SplatValues, n: usize) -> Result<SplatValues, EditError> {
    fn fits<T: AsRef<[f32]>>(list: &Option<Vec<T>>, n: usize) -> bool {
        list.as_ref().is_none_or(|l| {
            l.len() == n && l.iter().all(|v| v.as_ref().iter().all(|x| x.is_finite()))
        })
    }
    let finite_rest = values.sh_rest.as_ref().is_none_or(|rest| {
        rest.len() == n * values.sh_rest_count && rest.iter().all(|x| x.is_finite())
    });
    let lists_fit = fits(&values.positions, n)
        && fits(&values.scales, n)
        && fits(&values.rotations, n)
        && values
            .opacities
            .as_ref()
            .is_none_or(|o| o.len() == n && o.iter().all(|x| x.is_finite()))
        && fits(&values.sh_dc, n)
        && finite_rest;
    if !lists_fit {
        return Err(EditError::Invalid(
            "each list of values needs a finite value per splat",
        ));
    }
    if values.sh_rest.is_some() && ![0, 9, 24, 45].contains(&values.sh_rest_count) {
        return Err(EditError::Invalid(
            "there are 0, 9, 24 or 45 higher SH coefficients per splat",
        ));
    }
    for q in values.rotations.iter_mut().flatten() {
        let length = q.iter().map(|c| c * c).sum::<f32>().sqrt();
        if !(length > 1e-12 && length.is_finite()) {
            return Err(EditError::Invalid("a rotation can't be of zero length"));
        }
        *q = q.map(|c| c / length);
    }
    Ok(values)
}

impl Command for SetSplats {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        doc.edit_splats(&self.indices[..])
            .splats
            .set_subset(&self.indices, &self.after);
    }

    fn revert(&mut self, doc: &mut Document) {
        doc.edit_splats(&self.indices[..])
            .splats
            .set_subset(&self.indices, &self.before);
    }
}
