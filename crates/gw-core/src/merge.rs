//! Merging groups of splats into one each: [`Edit::MergeSplats`](crate::Edit::MergeSplats).

use crate::{Command, Document, EditError, SplatCloud, SplatState};

/// Each group's first splat takes its merged values, the others are
/// deleted. Undo puts back the first ones' values and the others' states.
pub(crate) struct MergeSplats {
    name: String,
    /// Each group's splats, the kept one first: `offsets[g]..offsets[g + 1]`.
    members: Vec<u32>,
    offsets: Vec<u32>,
    /// The splat kept per group.
    kept: Vec<u32>,
    /// Their new values, a row per group.
    merged: SplatCloud,
    /// The others' states from before, in the order of `members` (the
    /// kept ones' left out).
    before_states: Vec<SplatState>,
    /// The kept splats' values from before, while it's applied.
    before: Option<SplatCloud>,
}

impl MergeSplats {
    /// Group `g` being the next `sizes[g]` of `splats`, made against
    /// `doc`; `None` if there are no groups. See [`Edit::MergeSplats`](crate::Edit::MergeSplats)
    /// for what it checks.
    pub(crate) fn new(
        name: &str,
        doc: &Document,
        splats: Vec<u32>,
        sizes: &[u32],
        weights: &[f32],
        mut merged: SplatCloud,
    ) -> Result<Option<Self>, EditError> {
        let total: u64 = sizes.iter().map(|&s| u64::from(s)).sum();
        if sizes.contains(&0) || total != splats.len() as u64 {
            return Err(EditError::Invalid(
                "each group needs a splat, and the groups' sizes must add up to the splats",
            ));
        }
        if weights.len() != splats.len() || !weights.iter().all(|w| w.is_finite() && *w >= 0.0) {
            return Err(EditError::Invalid(
                "merging needs a weight, not negative, per splat",
            ));
        }
        if merged.len() != sizes.len() || !consistent(&merged) {
            return Err(EditError::Invalid("merging needs a merged splat per group"));
        }
        let n = doc.splats().len();
        let mut seen = vec![false; n];
        for &i in &splats {
            let slot = seen.get_mut(i as usize).ok_or(EditError::NoSplat(i))?;
            if std::mem::replace(slot, true) {
                return Err(EditError::Invalid("a splat can be in one group only"));
            }
        }
        if splats.is_empty() {
            return Ok(None);
        }
        let mut offsets = Vec::with_capacity(sizes.len() + 1);
        offsets.push(0u32);
        for &s in sizes {
            offsets.push(offsets[offsets.len() - 1] + s);
        }
        let kept: Vec<u32> = offsets[..sizes.len()]
            .iter()
            .map(|&o| splats[o as usize])
            .collect();
        let cloud = doc.splats();
        if merged.sh_rest_count != cloud.sh_rest_count {
            merged.sh_rest = cloud.sh_rest_means(&splats, weights, &offsets);
            merged.sh_rest_count = cloud.sh_rest_count;
        }
        // The merged shape includes the filter, unless it says otherwise.
        merged.filter_3d = cloud.filter_3d.as_ref().map(|_| {
            merged
                .filter_3d
                .take()
                .unwrap_or_else(|| vec![0.0; kept.len()])
        });
        let states = doc.states();
        let before_states = others(&splats, &offsets)
            .map(|i| states[i as usize])
            .collect();
        Ok(Some(Self {
            name: name.into(),
            members: splats,
            offsets,
            kept,
            merged,
            before_states,
            before: None,
        }))
    }
}

/// Whether `cloud`'s values are a row per splat each.
fn consistent(cloud: &SplatCloud) -> bool {
    let n = cloud.len();
    [
        cloud.scales.len(),
        cloud.rotations.len(),
        cloud.opacities.len(),
        cloud.sh_dc.len(),
    ]
    .iter()
    .all(|&l| l == n)
        && cloud.sh_rest.len() == n * cloud.sh_rest_count
        && cloud.filter_3d.as_ref().is_none_or(|f| f.len() == n)
}

/// The splats of each group but its first.
fn others<'a>(members: &'a [u32], offsets: &'a [u32]) -> impl Iterator<Item = u32> + 'a {
    offsets
        .windows(2)
        .flat_map(|w| members[w[0] as usize + 1..w[1] as usize].iter().copied())
}

impl Command for MergeSplats {
    fn name(&self) -> &str {
        &self.name
    }

    fn apply(&mut self, doc: &mut Document) {
        self.before = Some(doc.splats().subset(&self.kept));
        doc.edit_splats(&self.kept[..])
            .splats
            .set_subset(&self.kept, &self.merged);
        let states = doc.edit_states(&self.members[..]);
        for i in others(&self.members, &self.offsets) {
            states[i as usize].set(SplatState::DELETED, true);
        }
    }

    fn revert(&mut self, doc: &mut Document) {
        let Some(before) = self.before.take() else {
            return;
        };
        doc.edit_splats(&self.kept[..])
            .splats
            .set_subset(&self.kept, &before);
        let states = doc.edit_states(&self.members[..]);
        for (i, state) in others(&self.members, &self.offsets).zip(&self.before_states) {
            states[i as usize] = *state;
        }
    }
}
