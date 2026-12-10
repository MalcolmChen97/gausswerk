//! Separate: splits the splats into an object and its surroundings, from
//! strokes on each.
//!
//! Each splat goes to whichever stroke reaches it more cheaply along the
//! neighbour graph ([`crate::graph`]): one Dijkstra pass from all the
//! strokes' splats at once, each splat taking the side of the stroke that
//! reaches it first. A link between touching splats costs its length times
//! one plus its differences, each weighed ([`Cues`]) and squared, so the
//! links where the object meets its surroundings, whose differences jump,
//! cost far more than links within either.
//!
//! Each difference is measured in units of its median over the scene's
//! links, so a weight of 1 makes a typical difference cost as much again as
//! the link's length, whatever the scene's scale or colors.
//!
//! No single difference finds the edge everywhere. A floor's gaps and
//! shadows are as sharp a change of color as where an object stands on it,
//! but the floor goes on flat across them, while the surface turns where
//! the object stands: orientation and creases tell those apart where color
//! doesn't. They're fitted to the neighbourhood (and colors averaged over
//! it), as single splats' differences are mostly noise.
//!
//! Height, or how steeply a link climbs, isn't a cue: it charges as much for
//! going down an object's own sides from a stroke on its top as for
//! climbing onto it from the floor, so the floor's stroke takes the lower
//! sides. An object's own sharp edges are creases too, so a face no stroke
//! is on goes to whichever stroke is nearer: telling an object's convex
//! edges from the concave crease it stands in would take normals that
//! point outwards, which splats don't have.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;

use glam::{DMat3, DVec3, Mat3, Vec3};
use gw_core::attributes::oklab;
use gw_core::encoding::{sh_dc_to_rgb, sigmoid};
use gw_core::progress::{Cancelled, Span};
use gw_core::{Snapshot, apply_filter_3d};
use gw_plugin_api::serde::{Deserialize, Serialize};
use gw_plugin_api::{glam, gw_core};
use rayon::prelude::*;

use crate::graph::Graph;

/// How much each difference between touching splats counts against linking
/// them (0 leaves it out).
///
/// (The serde derives come through the plugin API, so `crate` tells them
/// where serde is.)
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)]
pub struct Cues {
    /// Hue and colorfulness (Oklab a and b).
    pub color: f32,
    /// Lightness (Oklab L): shadows differ mostly in this.
    pub lightness: f32,
    /// The angle between flat splats' surfaces, which turns where one
    /// surface meets another.
    pub orientation: f32,
    /// How sharply the surface bends around the splats (its curvature):
    /// high along creases, such as where an object stands on a floor.
    pub crease: f32,
    /// The ratio of the splats' sizes.
    pub size: f32,
    pub opacity: f32,
}

impl Default for Cues {
    fn default() -> Self {
        Self {
            color: 1.0,
            lightness: 0.3,
            orientation: 1.0,
            crease: 1.0,
            size: 0.3,
            opacity: 0.3,
        }
    }
}

/// Which side a stroke paints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Object,
    Surroundings,
}

/// What of a splat the differences compare.
#[derive(Clone, Copy, Default)]
struct Features {
    center: Vec3,
    /// Oklab, averaged with the touching splats': single splats' colors
    /// vary too much for their differences to show where surfaces meet.
    lab: Vec3,
    /// The surface's normal around the splat, and how far its neighbours
    /// stray from that plane (0 flat to 1/3 scattered): fitted to the
    /// centers of the splats within two links, so it's the surface's, not
    /// the splat's own.
    normal: Vec3,
    curvature: f32,
    /// Log of its largest scale.
    size: f32,
    opacity: f32,
}

/// A splat's own color, size and opacity, and its center in the scene.
#[derive(Clone, Copy, Default)]
struct Own {
    center: Vec3,
    lab: Vec3,
    size: f32,
    opacity: f32,
}

impl Own {
    fn of(doc: &Snapshot, linear: &[Mat3], translation: &[Vec3], i: usize) -> Self {
        let splats = doc.splats();
        let layer = usize::from(doc.layer_of()[i]);
        let m = linear[layer];
        let filter = splats.filter_3d.as_ref().map_or(0.0, |f| f[i]);
        let (scale, dim) = apply_filter_3d(splats.scales[i], filter);
        // An evenly scaling layer scales every size by the cube root of its
        // determinant.
        let layer_scale = m.determinant().abs().cbrt().max(1e-12);
        Self {
            center: m * Vec3::from(splats.positions[i]) + translation[layer],
            lab: oklab(sh_dc_to_rgb(splats.sh_dc[i]).clamp(Vec3::ZERO, Vec3::ONE)),
            size: (scale.max_element() * layer_scale).max(1e-12).ln(),
            opacity: sigmoid(splats.opacities[i]) * dim,
        }
    }
}

impl Features {
    fn of(graph: &Graph, own: &[Own], i: usize) -> Self {
        let near = graph.neighbours(i);
        let lab = near
            .iter()
            .fold(own[i].lab, |sum, &j| sum + own[j as usize].lab)
            / (near.len() + 1) as f32;
        let (normal, curvature) = surface(graph, own, i);
        Self {
            center: own[i].center,
            lab,
            normal,
            curvature,
            size: own[i].size,
            opacity: own[i].opacity,
        }
    }
}

/// The plane fitted to the centers within two links of splat `i`: its
/// normal, and the share of the spread across it (the surface variation of
/// point-cloud processing, a measure of curvature).
fn surface(graph: &Graph, own: &[Own], i: usize) -> (Vec3, f32) {
    let origin = own[i].center.as_dvec3();
    let mut sum = DVec3::ZERO;
    let mut outer = DMat3::ZERO;
    let mut count = 0.0;
    let mut add = |j: usize| {
        let d = own[j].center.as_dvec3() - origin;
        sum += d;
        outer += DMat3::from_cols(d * d.x, d * d.y, d * d.z);
        count += 1.0;
    };
    add(i);
    for &j in graph.neighbours(i) {
        add(j as usize);
        for &k in graph.neighbours(j as usize) {
            add(k as usize);
        }
    }
    if count < 4.0 {
        return (Vec3::ZERO, 0.0);
    }
    let mean = sum / count;
    let cov = outer / count - DMat3::from_cols(mean * mean.x, mean * mean.y, mean * mean.z);
    let (l1, l2, l3) = eigenvalues(cov);
    let total = l1 + l2 + l3;
    if total <= 0.0 {
        return (Vec3::ZERO, 0.0);
    }
    // (C - l1)(C - l2) = (l3 - l1)(l3 - l2) v vᵀ for the smallest one's
    // eigenvector v: its longest column points along v.
    let p = (cov - DMat3::from_diagonal(DVec3::splat(l1)))
        * (cov - DMat3::from_diagonal(DVec3::splat(l2)));
    let normal = [p.x_axis, p.y_axis, p.z_axis]
        .into_iter()
        .max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))
        .unwrap_or(DVec3::ZERO)
        .normalize_or_zero();
    (normal.as_vec3(), (l3 / total) as f32)
}

/// A symmetric 3×3 matrix's eigenvalues, largest first (the trigonometric
/// solution of its characteristic cubic).
fn eigenvalues(m: DMat3) -> (f64, f64, f64) {
    let (a, b, c) = (m.x_axis.x, m.y_axis.y, m.z_axis.z);
    let (d, e, f) = (m.y_axis.x, m.z_axis.y, m.z_axis.x);
    let off = d * d + e * e + f * f;
    if off <= 1e-30 {
        let mut v = [a, b, c];
        v.sort_by(|x, y| y.total_cmp(x));
        return (v[0], v[1], v[2]);
    }
    let q = (a + b + c) / 3.0;
    let p = (((a - q).powi(2) + (b - q).powi(2) + (c - q).powi(2) + 2.0 * off) / 6.0).sqrt();
    let r = (m - DMat3::from_diagonal(DVec3::splat(q))) * (1.0 / p);
    let half_det = (r.determinant() / 2.0).clamp(-1.0, 1.0);
    let phi = half_det.acos() / 3.0;
    let l1 = q + 2.0 * p * phi.cos();
    let l3 = q + 2.0 * p * (phi + 2.0 * std::f64::consts::PI / 3.0).cos();
    (l1, 3.0 * q - l1 - l3, l3)
}

/// The differences between two touching splats, in the order of
/// [`Cues::weights`], and the distance between them.
fn differences(a: &Features, b: &Features) -> ([f32; 6], f32) {
    let length = a.center.distance(b.center);
    let lab = b.lab - a.lab;
    let facing = a.normal.dot(b.normal).abs().min(1.0);
    (
        [
            lab.y.hypot(lab.z),
            lab.x.abs(),
            1.0 - facing,
            a.curvature.max(b.curvature),
            (a.size - b.size).abs(),
            (a.opacity - b.opacity).abs(),
        ],
        length,
    )
}

impl Cues {
    fn weights(&self) -> [f32; 6] {
        [
            self.color,
            self.lightness,
            self.orientation,
            self.crease,
            self.size,
            self.opacity,
        ]
    }
}

/// A stroke: the splats it painted, for one side.
#[derive(Clone)]
pub struct Stroke {
    pub side: Side,
    pub splats: Arc<[u32]>,
}

/// The split between the strokes taken in so far, kept to take more in.
///
/// Each splat goes to the side whose strokes reach it most cheaply. A new
/// stroke only adds places to start from, so it can only lower what
/// reaching a splat costs: the pass goes on from the new stroke alone, over
/// the splats it now reaches first, rather than over the whole scene again.
/// The splats' features are kept too, as they change only with the scene.
pub struct Split {
    /// The graph the features were measured on.
    graph: Arc<Graph>,
    features: Vec<Features>,
    scales: [f32; 6],
    /// The cues and strokes the sides were found with.
    cues: Cues,
    strokes: Vec<Stroke>,
    /// Each splat's cheapest cost from a stroke, and the side that stroke
    /// paints (0 for none, else `Side as u8 + 1`).
    best: Vec<f32>,
    side: Vec<u8>,
}

impl Split {
    /// Measures the features of `doc`'s splats, with no stroke taken in.
    pub fn new(doc: &Snapshot, graph: Arc<Graph>, progress: Span) -> Result<Self, Cancelled> {
        let n = doc.len().min(graph.len());
        let layers = doc.layers().len();
        let matrices: Vec<_> = (0..layers).map(|l| doc.layer_matrix(l)).collect();
        let linear: Vec<Mat3> = matrices.iter().copied().map(Mat3::from_mat4).collect();
        let translation: Vec<Vec3> = matrices.iter().map(|m| m.w_axis.truncate()).collect();
        let own: Vec<Own> = (0..n)
            .into_par_iter()
            .map(|i| {
                if graph.neighbours(i).is_empty() {
                    Own::default()
                } else {
                    Own::of(doc, &linear, &translation, i)
                }
            })
            .collect();
        progress.set(0.3)?;
        let features: Vec<Features> = (0..n)
            .into_par_iter()
            .map(|i| Features::of(&graph, &own, i))
            .collect();
        drop(own);
        progress.set(0.9)?;
        let scales = median_differences(&graph, &features);
        Ok(Self {
            graph,
            features,
            scales,
            cues: Cues::default(),
            strokes: Vec::new(),
            best: vec![f32::INFINITY; n],
            side: vec![0; n],
        })
    }

    /// Whether the features are `graph`'s, that is the scene's as it is
    /// (a graph is made for the splats as they were).
    pub fn is_on(&self, graph: &Arc<Graph>) -> bool {
        Arc::ptr_eq(&self.graph, graph)
    }

    /// Splits by `strokes` (where they overlap, the later one's side
    /// counts) and `cues`. Strokes that follow those taken in last time,
    /// with the same cues, are added to that split; anything else starts
    /// over.
    pub fn take_in(
        &mut self,
        strokes: &[Stroke],
        cues: &Cues,
        progress: Span,
    ) -> Result<(), Cancelled> {
        let kept = self.strokes.len();
        let follows = self.cues == *cues
            && strokes.len() >= kept
            && self
                .strokes
                .iter()
                .zip(strokes)
                .all(|(a, b)| a.side == b.side && Arc::ptr_eq(&a.splats, &b.splats));
        let new = strokes.get(kept..).unwrap_or(&[]);
        // A new stroke on a splat an earlier one painted for the other side
        // hands it over, with every splat that reached first through it:
        // costs don't drop there, so going on from the new stroke alone
        // wouldn't find them.
        let hands_over = || {
            new.iter().any(|s| {
                s.splats.iter().any(|&i| {
                    let i = i as usize;
                    i < self.best.len() && self.best[i] == 0.0 && self.side[i] != s.side as u8 + 1
                })
            })
        };
        let from = if follows && !hands_over() {
            new
        } else {
            self.best.fill(f32::INFINITY);
            self.side.fill(0);
            strokes
        };
        self.cues = *cues;
        self.strokes = strokes.to_vec();
        let n = self.best.len();
        let mut heap = BinaryHeap::new();
        for stroke in from {
            for &i in stroke.splats.iter().filter(|&&i| (i as usize) < n) {
                self.best[i as usize] = 0.0;
                self.side[i as usize] = stroke.side as u8 + 1;
                heap.push(Reverse((0u32, i)));
            }
        }
        self.spread(heap, progress)
    }

    /// Goes on from the splats in `heap` (each with its cost's bits): one
    /// pass from them all at once, each splat it reaches more cheaply than
    /// before taking the side that got there. Costs are non-negative, so
    /// their bits sort as they do.
    fn spread(
        &mut self,
        mut heap: BinaryHeap<Reverse<(u32, u32)>>,
        progress: Span,
    ) -> Result<(), Cancelled> {
        // Borrowing the fields apart lets `cost` read the features while
        // the loop writes `best` and `side`, which borrowing `self` whole
        // wouldn't.
        let Self {
            graph,
            features,
            scales,
            cues,
            best,
            side,
            ..
        } = self;
        let n = best.len();
        let weights = cues.weights();
        let cost = |i: usize, j: usize| {
            let (diffs, length) = differences(&features[i], &features[j]);
            let penalty: f32 = (0..6)
                .map(|k| {
                    let d = diffs[k] / scales[k];
                    weights[k] * d * d
                })
                .sum();
            length * (1.0 + penalty)
        };
        let mut settled = 0usize;
        while let Some(Reverse((bits, i))) = heap.pop() {
            let i = i as usize;
            // A splat reached more cheaply since this entry was pushed.
            if f32::from_bits(bits) > best[i] {
                continue;
            }
            settled += 1;
            if settled.is_multiple_of(65_536) {
                progress.set(settled as f32 / n as f32)?;
            }
            for &j in graph.neighbours(i) {
                let j = j as usize;
                let reach = best[i] + cost(i, j);
                if reach < best[j] {
                    best[j] = reach;
                    side[j] = side[i];
                    heap.push(Reverse((reach.to_bits(), j as u32)));
                }
            }
        }
        Ok(())
    }

    /// The splats on the object's side: a bitset over all splats (bit
    /// `i % 32` of word `i / 32`). Splats no stroke reaches are left out.
    pub fn object(&self) -> Vec<u32> {
        let object = Side::Object as u8 + 1;
        let mut words = vec![0u32; self.side.len().div_ceil(32)];
        for (i, &s) in self.side.iter().enumerate() {
            if s == object {
                words[i / 32] |= 1 << (i % 32);
            }
        }
        words
    }
}

/// Each difference's median over a sample of the links, the unit it's
/// measured in (never 0, so a cue the scene doesn't vary in costs nothing
/// extra but doesn't divide by zero).
fn median_differences(graph: &Graph, features: &[Features]) -> [f32; 6] {
    const SAMPLE: usize = 20_000;
    let n = graph.len().min(features.len());
    let step = (n / SAMPLE).max(1);
    let mut columns: [Vec<f32>; 6] = Default::default();
    for i in (0..n).step_by(step) {
        if let Some(&j) = graph.neighbours(i).first() {
            let (diffs, _) = differences(&features[i], &features[j as usize]);
            for (column, d) in columns.iter_mut().zip(diffs) {
                column.push(d);
            }
        }
    }
    columns.map(|mut column| {
        if column.is_empty() {
            return 1.0;
        }
        let mid = column.len() / 2;
        let (_, median, _) = column.select_nth_unstable_by(mid, f32::total_cmp);
        median.max(1e-6)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use glam::Quat;
    use gw_core::progress::Progress;
    use gw_core::{Document, SplatCloud};

    use super::*;
    use crate::graph::{Touching, bit};

    /// A floor of flat splats a tenth apart in z = 0, from -1 to 1, and a
    /// box of side 0.6 standing on its middle, made of flat splats on its
    /// top and sides, colored `floor` and `object` (sRGB). The box's
    /// splats come after the floor's; returns how many the floor has.
    pub(crate) fn box_on_floor(floor: Vec3, object: Vec3) -> (SplatCloud, usize) {
        let mut cloud = SplatCloud::with_capacity(0, 0);
        let add = |cloud: &mut SplatCloud, at: Vec3, normal: Vec3, color: Vec3| {
            let q = Quat::from_rotation_arc(Vec3::Z, normal);
            cloud.positions.push(at.into());
            cloud
                .scales
                .push([0.08f32.ln(), 0.08f32.ln(), 0.004f32.ln()]);
            cloud.rotations.push([q.w, q.x, q.y, q.z]);
            cloud.opacities.push(4.0);
            cloud.sh_dc.push(gw_core::encoding::rgb_to_sh_dc(color));
        };
        let steps = |from: f32, to: f32| {
            let n = ((to - from) / 0.1).round() as i32;
            (0..=n).map(move |k| from + k as f32 * 0.1)
        };
        for x in steps(-1.0, 1.0) {
            for y in steps(-1.0, 1.0) {
                add(&mut cloud, Vec3::new(x, y, 0.0), Vec3::Z, floor);
            }
        }
        let floor_count = cloud.len();
        for a in steps(-0.3, 0.3) {
            for b in steps(-0.3, 0.3) {
                add(&mut cloud, Vec3::new(a, b, 0.6), Vec3::Z, object);
            }
            for h in steps(0.1, 0.5) {
                add(&mut cloud, Vec3::new(a, -0.3, h), Vec3::NEG_Y, object);
                add(&mut cloud, Vec3::new(a, 0.3, h), Vec3::Y, object);
                add(&mut cloud, Vec3::new(-0.3, a, h), Vec3::NEG_X, object);
                add(&mut cloud, Vec3::new(0.3, a, h), Vec3::X, object);
            }
        }
        (cloud, floor_count)
    }

    /// The share of the box's splats and of the floor's on the object's
    /// side, split from strokes on the faces of the box `on_object` keeps
    /// (by center) and on the floor around it.
    fn shares(
        cloud: SplatCloud,
        floor: usize,
        on_object: impl Fn(Vec3) -> bool,
        cues: &Cues,
    ) -> (f32, f32) {
        let doc = Document::new(cloud, "t");
        let progress = Progress::default();
        let graph = Graph::for_doc(&doc, Touching::default(), None, progress.span(0.0, 1.0))
            .expect("not cancelled");
        let strokes = [
            stroke(&doc, Side::Object, |i, p| i >= floor && on_object(p)),
            stroke(&doc, Side::Surroundings, |i, p| {
                i < floor && (0.6..0.9).contains(&p.x.abs().max(p.y.abs()))
            }),
        ];
        let mut split = Split::new(&doc, graph, progress.span(0.0, 1.0)).expect("not cancelled");
        split
            .take_in(&strokes, cues, progress.span(0.0, 1.0))
            .expect("not cancelled");
        let object = split.object();
        let on = |range: std::ops::Range<usize>| {
            let len = range.len() as f32;
            range.filter(|&i| bit(&object, i)).count() as f32 / len
        };
        (on(floor..doc.len()), on(0..floor))
    }

    /// A stroke across the box as seen from above one corner: over its top
    /// and the two sides facing that way.
    fn seen_from_a_corner(p: Vec3) -> bool {
        let line = (p.x - p.y).abs() < 0.1;
        line && (p.z > 0.55 || p.x < -0.25 || p.y < -0.25)
    }

    #[test]
    fn a_box_splits_from_the_floor_it_stands_on() {
        let (cloud, floor) = box_on_floor(Vec3::new(0.7, 0.6, 0.45), Vec3::splat(0.2));
        let (object, ground) = shares(cloud, floor, seen_from_a_corner, &Cues::default());
        assert!(object > 0.95, "{object} of the box");
        assert!(ground < 0.05, "{ground} of the floor");
    }

    /// Where the box is the floor's color, its shape still parts them,
    /// once each face has a stroke: its own edges are creases too, so a
    /// face without one goes to whichever stroke is nearer.
    #[test]
    fn the_shape_parts_what_the_color_doesnt() {
        let color = Vec3::new(0.5, 0.45, 0.4);
        let (cloud, floor) = box_on_floor(color, color);
        let every_face = |p: Vec3| p.x.abs() < 0.1 || p.y.abs() < 0.1;
        let (object, ground) = shares(cloud, floor, every_face, &Cues::default());
        assert!(object > 0.95, "{object} of the box");
        assert!(ground < 0.05, "{ground} of the floor");
    }

    /// The object's side split from `strokes` all at once, and taking in
    /// all but the first `first` after those.
    fn at_once_and_added(doc: &Document, strokes: &[Stroke], first: usize) -> (Vec<u32>, Vec<u32>) {
        let progress = Progress::default();
        let graph = Graph::for_doc(doc, Touching::default(), None, progress.span(0.0, 1.0))
            .expect("not cancelled");
        let cues = Cues::default();
        let span = || progress.span(0.0, 1.0);
        let mut once = Split::new(doc, Arc::clone(&graph), span()).expect("not cancelled");
        once.take_in(strokes, &cues, span()).expect("not cancelled");
        let mut added = Split::new(doc, graph, span()).expect("not cancelled");
        added
            .take_in(&strokes[..first], &cues, span())
            .expect("not cancelled");
        added
            .take_in(strokes, &cues, span())
            .expect("not cancelled");
        (once.object(), added.object())
    }

    /// A stroke for `side` on the splats `on` keeps (by index and center).
    fn stroke(doc: &Document, side: Side, on: impl Fn(usize, Vec3) -> bool) -> Stroke {
        let positions = &doc.splats().positions;
        Stroke {
            side,
            splats: (0..doc.len())
                .filter(|&i| on(i, Vec3::from(positions[i])))
                .map(|i| i as u32)
                .collect(),
        }
    }

    /// A stroke added to a split, even one on a splat an earlier stroke
    /// painted for the other side, splits as all the strokes at once do.
    #[test]
    fn a_stroke_added_splits_as_all_at_once() {
        let (cloud, floor) = box_on_floor(Vec3::new(0.7, 0.6, 0.45), Vec3::splat(0.2));
        let doc = Document::new(cloud, "t");
        let ring = |i: usize, p: Vec3| i < floor && (0.6..0.9).contains(&p.x.abs().max(p.y.abs()));
        let base = [
            stroke(&doc, Side::Object, |i, p| i >= floor && p.z > 0.55),
            stroke(&doc, Side::Surroundings, ring),
        ];
        // On a corner of the floor, past the ring: it takes the corner.
        let corner = stroke(&doc, Side::Object, |i, p| {
            i < floor && p.x > 0.8 && p.y > 0.8
        });
        // Over part of the floor's ring: it hands those over.
        let over = stroke(&doc, Side::Object, |i, p| ring(i, p) && p.x > 0.6);
        let before = at_once_and_added(&doc, &base, base.len()).0;
        for added in [corner, over] {
            let strokes = [base[0].clone(), base[1].clone(), added];
            let (once, added) = at_once_and_added(&doc, &strokes, 2);
            let differ = (0..doc.len())
                .filter(|&i| bit(&once, i) != bit(&added, i))
                .count();
            assert_eq!(differ, 0, "{differ} splats on another side");
            assert!(once != before, "the stroke changes the split");
        }
    }

    #[test]
    fn eigenvalues_are_found_largest_first() {
        let m = DMat3::from_cols(
            DVec3::new(4.0, 1.0, 0.0),
            DVec3::new(1.0, 3.0, 0.5),
            DVec3::new(0.0, 0.5, 1.0),
        );
        let (a, b, c) = eigenvalues(m);
        assert!(a >= b && b >= c);
        for l in [a, b, c] {
            let det = (m - DMat3::from_diagonal(DVec3::splat(l))).determinant();
            assert!(det.abs() < 1e-9, "{l} gives {det}");
        }
    }
}
