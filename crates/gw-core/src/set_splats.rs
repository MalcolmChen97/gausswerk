//! Setting splats' values from buffers: [`Edit::SetSplats`](crate::Edit::SetSplats)
//! and [`Edit::RewriteSplats`](crate::Edit::RewriteSplats).

use rayon::prelude::*;

use crate::cloud::SplatsMut;
use crate::column::{Column, ColumnMut};
use crate::edit::ensure;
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

    /// For the splats among `splats` that `set` takes, `values` checked
    /// with the edit ([`SplatValues::check`]).
    fn of(
        name: &str,
        doc: &Document,
        splats: &[u32],
        mut values: SplatValues,
        set: impl Fn(usize) -> bool + Sync,
    ) -> Result<Option<Self>, EditError> {
        let len = doc.splats().len();
        if let Some(&bad) = splats.par_iter().find_any(|&&i| i as usize >= len) {
            return Err(EditError::NoSplat(bad));
        }
        for q in values.rotations.iter_mut().flatten() {
            if let Some(length) = length(q) {
                *q = q.map(|c| c / length);
            }
        }
        let n = doc.splats().sh_rest_count();
        // Most edits name each splat once, in order, all of them taken:
        // their values are already in place.
        let in_order = splats.par_windows(2).all(|w| w[0] < w[1])
            && splats.par_iter().all(|&i| set(i as usize))
            && values
                .sh_rest
                .as_ref()
                .is_none_or(|_| values.sh_rest_count == n);
        let (indices, after) = if in_order {
            // The document's SH layout, which `before` has, so that equal
            // values compare equal when `sh_rest` isn't set.
            let after = SplatValues {
                sh_rest_count: n,
                ..values
            };
            (splats.to_vec(), after)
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
    /// `Err` unless each list it holds has a value per splat of `n`, all
    /// finite, its rotations with a length.
    pub(crate) fn check(&self, n: usize) -> Result<(), EditError> {
        fn fits<const N: usize>(list: &Option<Vec<[f32; N]>>, n: usize) -> bool {
            list.as_ref()
                .is_none_or(|l| l.len() == n && l.as_flattened().iter().all(|x| x.is_finite()))
        }
        let flat_fits = |list: &Option<Vec<f32>>, n: usize| {
            list.as_ref()
                .is_none_or(|l| l.len() == n && l.iter().all(|x| x.is_finite()))
        };
        ensure(
            fits(&self.positions, n)
                && fits(&self.scales, n)
                && fits(&self.rotations, n)
                && flat_fits(&self.opacities, n)
                && fits(&self.sh_dc, n)
                && flat_fits(&self.sh_rest, n * self.sh_rest_count),
            "each list of values needs a finite value per splat",
        )?;
        ensure(
            self.sh_rest.is_none() || [0, 9, 24, 45].contains(&self.sh_rest_count),
            "there are 0, 9, 24 or 45 higher SH coefficients per splat",
        )?;
        ensure(
            self.rotations.iter().flatten().all(|q| length(q).is_some()),
            "a rotation can't be of zero length",
        )
    }

    /// The values of `cloud`'s splats `indices`, a row each, of the kinds
    /// `kinds` holds.
    fn read(cloud: &SplatCloud, indices: &[u32], kinds: &SplatValues) -> SplatValues {
        fn pick<T: Copy + Send + Sync>(
            of: &Option<Vec<T>>,
            from: &Column<T>,
            indices: &[u32],
        ) -> Option<Vec<T>> {
            of.as_ref()
                .map(|_| indices.par_iter().map(|&i| from[i as usize]).collect())
        }
        let n = cloud.sh_rest_count();
        SplatValues {
            positions: pick(&kinds.positions, &cloud.positions, indices),
            scales: pick(&kinds.scales, &cloud.scales, indices),
            rotations: pick(&kinds.rotations, &cloud.rotations, indices),
            opacities: pick(&kinds.opacities, &cloud.opacities, indices),
            sh_dc: pick(&kinds.sh_dc, &cloud.sh_dc, indices),
            sh_rest: kinds.sh_rest.as_ref().map(|_| {
                indices
                    .par_iter()
                    .flat_map_iter(|&i| cloud.sh_rest.row(i as usize))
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
    fn write(&self, mut splats: SplatsMut<'_>, indices: &[u32]) {
        fn put<T: Copy>(list: &Option<Vec<T>>, mut to: ColumnMut<'_, T>, indices: &[u32]) {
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
            let n = splats.sh_rest.width();
            assert_eq!(self.sh_rest_count, n, "SH layout changed");
            for (&i, row) in indices.iter().zip(rest.chunks_exact(n.max(1))) {
                let i = i as usize;
                splats.sh_rest.row_mut(i).copy_from_slice(&row[..n]);
            }
        }
    }
}

/// A quaternion's length; `None` if it can't be normalized.
fn length(q: &[f32; 4]) -> Option<f32> {
    let length = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    (length > 1e-12 && length.is_finite()).then_some(length)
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
