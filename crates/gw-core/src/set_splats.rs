//! Setting splats' values from buffers: [`Edit::SetSplats`](crate::Edit::SetSplats)
//! and [`Edit::RewriteSplats`](crate::Edit::RewriteSplats).

use rayon::prelude::*;

use crate::cloud::SplatsMut;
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
    /// Their values of the kinds it sets, a row per splat, with the
    /// document's SH layout.
    before: SplatValues,
    after: SplatValues,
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
        set: impl Fn(usize) -> bool + Sync,
    ) -> Result<Option<Self>, EditError> {
        let values = checked(values, splats.len())?;
        let len = doc.splats().len();
        if let Some(&bad) = splats.par_iter().find_any(|&&i| i as usize >= len) {
            return Err(EditError::NoSplat(bad));
        }
        let n = doc.splats().sh_rest_count;
        // Most edits name each splat once, in order, all of them taken:
        // their values are already in place.
        let in_order = splats.par_windows(2).all(|w| w[0] < w[1])
            && splats.par_iter().all(|&i| set(i as usize))
            && values
                .sh_rest
                .as_ref()
                .is_none_or(|_| values.sh_rest_count == n);
        let (indices, after) = if in_order {
            (splats.to_vec(), values)
        } else {
            // Each splat with where its values are, the last of those for
            // a splat named twice.
            let mut at: Vec<(u32, usize)> = (0..splats.len())
                .map(|k| (splats[k], k))
                .filter(|&(i, _)| set(i as usize))
                .collect();
            at.sort_unstable();
            at.reverse();
            at.dedup_by_key(|(i, _)| *i);
            at.reverse();
            let rows: Vec<usize> = at.iter().map(|&(_, k)| k).collect();
            let indices = at.into_iter().map(|(i, _)| i).collect();
            (indices, values.rows(&rows, n))
        };
        let before = SplatValues::read(doc.splats(), &indices, &after);
        Ok((after != before).then(|| Self {
            name: name.into(),
            indices,
            before,
            after,
        }))
    }
}

impl SplatValues {
    /// The values of `cloud`'s splats `indices`, a row each, of the kinds
    /// `kinds` holds.
    fn read(cloud: &SplatCloud, indices: &[u32], kinds: &SplatValues) -> SplatValues {
        fn pick<T: Copy + Send + Sync>(
            of: &Option<Vec<T>>,
            from: &[T],
            indices: &[u32],
        ) -> Option<Vec<T>> {
            of.as_ref()
                .map(|_| indices.par_iter().map(|&i| from[i as usize]).collect())
        }
        let n = cloud.sh_rest_count;
        SplatValues {
            positions: pick(&kinds.positions, &cloud.positions, indices),
            scales: pick(&kinds.scales, &cloud.scales, indices),
            rotations: pick(&kinds.rotations, &cloud.rotations, indices),
            opacities: pick(&kinds.opacities, &cloud.opacities, indices),
            sh_dc: pick(&kinds.sh_dc, &cloud.sh_dc, indices),
            sh_rest: kinds.sh_rest.as_ref().map(|_| {
                indices
                    .par_iter()
                    .flat_map_iter(|&i| &cloud.sh_rest[i as usize * n..(i as usize + 1) * n])
                    .copied()
                    .collect()
            }),
            sh_rest_count: n,
        }
    }

    /// Its rows `rows`, in that order, with `n` SH floats after the base
    /// color each.
    fn rows(self, rows: &[usize], n: usize) -> SplatValues {
        fn pick<T: Copy + Send + Sync>(list: Option<Vec<T>>, rows: &[usize]) -> Option<Vec<T>> {
            list.map(|l| rows.par_iter().map(|&k| l[k]).collect())
        }
        let m = self.sh_rest_count;
        SplatValues {
            positions: pick(self.positions, rows),
            scales: pick(self.scales, rows),
            rotations: pick(self.rotations, rows),
            opacities: pick(self.opacities, rows),
            sh_dc: pick(self.sh_dc, rows),
            sh_rest: self.sh_rest.map(|rest| {
                rows.par_iter()
                    .flat_map_iter(|&k| {
                        convert_sh_rest(&rest[k * m..(k + 1) * m], n).collect::<Vec<_>>()
                    })
                    .collect()
            }),
            sh_rest_count: n,
        }
    }

    /// Writes its rows into `splats`' splats `indices`, a row each.
    fn write(&self, splats: SplatsMut<'_>, indices: &[u32]) {
        fn put<T: Copy>(list: &Option<Vec<T>>, to: &mut [T], indices: &[u32]) {
            if let Some(list) = list {
                for (&i, v) in indices.iter().zip(list) {
                    to[i as usize] = *v;
                }
            }
        }
        put(&self.positions, splats.positions, indices);
        put(&self.scales, splats.scales, indices);
        put(&self.rotations, splats.rotations, indices);
        put(&self.opacities, splats.opacities, indices);
        put(&self.sh_dc, splats.sh_dc, indices);
        if let Some(rest) = &self.sh_rest {
            let n = splats.sh_rest_count;
            assert_eq!(self.sh_rest_count, n, "SH layout changed");
            for (&i, row) in indices.iter().zip(rest.chunks_exact(n.max(1))) {
                let i = i as usize;
                splats.sh_rest[i * n..(i + 1) * n].copy_from_slice(&row[..n]);
            }
        }
    }

    /// Whether it holds the same kinds of values as `other`.
    fn same_kinds(&self, other: &SplatValues) -> bool {
        self.positions.is_some() == other.positions.is_some()
            && self.scales.is_some() == other.scales.is_some()
            && self.rotations.is_some() == other.rotations.is_some()
            && self.opacities.is_some() == other.opacities.is_some()
            && self.sh_dc.is_some() == other.sh_dc.is_some()
            && self.sh_rest.is_some() == other.sh_rest.is_some()
    }

    /// Adds `other`'s rows `rows` after its own (same kinds and layout).
    fn append_rows(&mut self, other: &SplatValues, rows: &[u32]) {
        fn add<T: Copy>(list: &mut Option<Vec<T>>, from: &Option<Vec<T>>, rows: &[u32]) {
            if let (Some(list), Some(from)) = (list, from) {
                list.extend(rows.iter().map(|&k| from[k as usize]));
            }
        }
        add(&mut self.positions, &other.positions, rows);
        add(&mut self.scales, &other.scales, rows);
        add(&mut self.rotations, &other.rotations, rows);
        add(&mut self.opacities, &other.opacities, rows);
        add(&mut self.sh_dc, &other.sh_dc, rows);
        if let (Some(rest), Some(from)) = (&mut self.sh_rest, &other.sh_rest) {
            let n = other.sh_rest_count;
            for &k in rows {
                let k = k as usize;
                rest.extend_from_slice(&from[k * n..(k + 1) * n]);
            }
        }
    }
}

/// The splats a run of [`SetSplats`] of the same kinds of values set, one
/// after another, each kept once ([`crate::History::apply_merged`]): as it
/// was before the first set it, and as the last left it.
pub(crate) struct SetSplatsRun {
    name: String,
    /// The splats set, each once, in the order they were first set.
    indices: Vec<u32>,
    /// Which splats `indices` holds, a bit each.
    seen: Vec<u64>,
    /// Their values from before, of the kinds the run sets.
    before: SplatValues,
    /// Their values as the run left them, taken when it's reverted: while
    /// it's applied, the document holds them.
    after: Option<SplatValues>,
}

impl SetSplatsRun {
    pub(crate) fn new(first: SetSplats) -> Self {
        let mut run = Self {
            name: first.name,
            indices: first.indices,
            seen: Vec::new(),
            before: first.before,
            after: None,
        };
        for k in 0..run.indices.len() {
            run.mark(run.indices[k]);
        }
        run
    }

    /// Whether [`Self::absorb`] can take in `set`: it sets the same
    /// kinds of values.
    pub(crate) fn takes(&self, set: &SetSplats) -> bool {
        self.before.same_kinds(&set.before)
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
        self.before.append_rows(&set.before, &rows);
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
            after.write(doc.edit_splats(&self.indices[..]).splats, &self.indices);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        if self.after.is_none() {
            self.after = Some(SplatValues::read(doc.splats(), &self.indices, &self.before));
        }
        self.before
            .write(doc.edit_splats(&self.indices[..]).splats, &self.indices);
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
        self.after
            .write(doc.edit_splats(&self.indices[..]).splats, &self.indices);
    }

    fn revert(&mut self, doc: &mut Document) {
        self.before
            .write(doc.edit_splats(&self.indices[..]).splats, &self.indices);
    }
}
