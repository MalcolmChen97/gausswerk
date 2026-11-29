//! A decimation split up for refining it: training what it kept against
//! views of the splats it decimated (the Decimate panel's refine, on the
//! GPU). A layer at a time, as each layer's splats are in its own space,
//! and the renderer evaluates their SH there too.
//!
//! What's trained is every splat the decimation keeps, the merged ones and
//! those in no group alike: left out, the ones in no group would be missing
//! from what's trained but not from the views, and the merged splats would
//! stretch over where they are.

use std::collections::{BTreeMap, HashMap};

use gw_core::{Document, SplatCloud, apply_filter_3d};

use super::{DecimateSource, DecimateSplats};

/// The splats a [`DecimateSource`] gathered, whole (SH and 3D filter), with
/// their layers: what a refine draws its views of.
pub struct Originals {
    cloud: SplatCloud,
    layer_of: Vec<u16>,
}

/// How a document holds its splats, which [`DecimateSplats::refined`]
/// writes back in: small, to keep until the refine is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub sh_rest_count: usize,
    /// Whether it has 3D filters.
    pub filter: bool,
}

impl Originals {
    /// How the document gathered from holds its splats.
    pub fn layout(&self) -> Layout {
        Layout {
            sh_rest_count: self.cloud.sh_rest_count,
            filter: self.cloud.filter_3d.is_some(),
        }
    }
}

/// One layer's part of a decimation, for training.
pub struct RefineLayer {
    /// The document's layer.
    pub layer: usize,
    /// The layer's splats decimated, as they were.
    pub originals: SplatCloud,
    /// What they became: the merged splats and those in no group, with
    /// their 3D filters baked in (they have none left).
    pub kept: SplatCloud,
    /// Each kept splat's document index.
    pub indices: Vec<u32>,
}

impl DecimateSource {
    /// The splats gathered, whole, from `doc` (the document gathered from).
    pub fn originals(&self, doc: &Document) -> Originals {
        Originals {
            cloud: doc.splats().subset(&self.indices),
            layer_of: self
                .indices
                .iter()
                .map(|&i| doc.layer_of()[i as usize])
                .collect(),
        }
    }
}

impl DecimateSplats {
    /// What a refine trains, layer by layer, in the layers' order:
    /// `source` being what this decimated, and `originals` its splats.
    pub fn refine_layers(
        &self,
        source: &DecimateSource,
        originals: &Originals,
    ) -> Vec<RefineLayer> {
        let Originals { cloud, layer_of } = originals;
        let n = cloud.sh_rest_count;
        // Each document index's place in the source (u32::MAX: not in it).
        let end = source.indices.iter().max().map_or(0, |&i| i as usize + 1);
        let mut place = vec![u32::MAX; end];
        for (k, &i) in source.indices.iter().enumerate() {
            place[i as usize] = k as u32;
        }
        let at = |doc: u32| place[doc as usize];
        // The merged splats with their SH, averaged from the originals.
        let members: Vec<u32> = self.members.iter().map(|&m| at(m)).collect();
        let mut merged = self.merged.clone();
        merged.sh_rest = cloud.sh_rest_means(&members, &self.weights, &self.offsets);
        merged.sh_rest_count = n;
        merged.filter_3d = None;
        let mut grouped = vec![false; cloud.len()];
        for &m in &members {
            grouped[m as usize] = true;
        }

        // Per layer: the originals, the merged splats' slots, those in no
        // group (by place in the source), and the kept ones' indices.
        #[derive(Default)]
        struct Picks {
            originals: Vec<u32>,
            slots: Vec<u32>,
            lone: Vec<u32>,
            indices: Vec<u32>,
        }
        let mut picks: BTreeMap<u16, Picks> = BTreeMap::new();
        for (s, &rep) in self.reps.iter().enumerate() {
            let p = picks.entry(layer_of[at(rep) as usize]).or_default();
            p.slots.push(s as u32);
            p.indices.push(rep);
        }
        for k in 0..source.indices.len() {
            let p = picks.entry(layer_of[k]).or_default();
            p.originals.push(k as u32);
            if !grouped[k] {
                p.lone.push(k as u32);
            }
        }
        picks
            .into_iter()
            .map(|(layer, mut p)| {
                let mut kept = merged.subset(&p.slots);
                kept.append(&baked_filter(cloud.subset(&p.lone)));
                p.indices
                    .extend(p.lone.iter().map(|&k| source.indices[k as usize]));
                RefineLayer {
                    layer: usize::from(layer),
                    originals: cloud.subset(&p.originals),
                    kept,
                    indices: p.indices,
                }
            })
            .collect()
    }

    /// This decimation with what a refine made of [`Self::refine_layers`]'
    /// kept splats: for each layer, the document indices of those it kept
    /// and their data. The splats it dropped (trained fainter than the
    /// renderer draws) are deleted too. `layout` is the document's, which
    /// the data is converted to (training keeps SH up to degree 3).
    pub fn refined(
        mut self,
        layers: impl IntoIterator<Item = (Vec<u32>, SplatCloud)>,
        mut dropped: Vec<u32>,
        layout: Layout,
    ) -> Self {
        let mut reps = Vec::new();
        let mut merged = SplatCloud::with_capacity(0, layout.sh_rest_count);
        for (indices, cloud) in layers {
            reps.extend(indices);
            merged.append(&cloud);
        }
        // Training has none, so those it trained have none left.
        merged.filter_3d = layout.filter.then(|| vec![0.0; merged.len()]);
        // The groups again, a kept splat first: the groups whose first splat
        // was kept, and the splats in no group alone. A dropped splat's
        // group goes with it.
        let group_of: HashMap<u32, usize> = self
            .offsets
            .windows(2)
            .enumerate()
            .map(|(g, w)| (self.members[w[0] as usize], g))
            .collect();
        let group = |g: usize| self.offsets[g] as usize..self.offsets[g + 1] as usize;
        let (mut members, mut weights, mut offsets) = (Vec::new(), Vec::new(), vec![0u32]);
        for &rep in &reps {
            match group_of.get(&rep) {
                Some(&g) => {
                    members.extend_from_slice(&self.members[group(g)]);
                    weights.extend_from_slice(&self.weights[group(g)]);
                }
                None => {
                    members.push(rep);
                    weights.push(1.0);
                }
            }
            offsets.push(members.len() as u32);
        }
        let extra: Vec<u32> = dropped
            .iter()
            .filter_map(|d| group_of.get(d))
            .flat_map(|&g| self.members[group(g)][1..].iter().copied())
            .collect();
        dropped.extend(extra);
        self.kept = reps.len();
        self.reps = reps;
        self.merged = merged;
        self.members = members;
        self.weights = weights;
        self.offsets = offsets;
        self.dropped = dropped;
        self
    }
}

/// `cloud` with its 3D filter baked into its scales and opacities.
fn baked_filter(mut cloud: SplatCloud) -> SplatCloud {
    let Some(filters) = cloud.filter_3d.take() else {
        return cloud;
    };
    for (i, filter) in filters.into_iter().enumerate() {
        let (scale, dim) = apply_filter_3d(cloud.scales[i], filter);
        cloud.scales[i] = scale.ln().into();
        let alpha = gw_core::primitive::sigmoid(cloud.opacities[i]) * dim;
        cloud.opacities[i] = gw_core::primitive::logit(alpha.max(1e-6));
    }
    cloud
}
