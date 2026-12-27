use glam::{Quat, Vec2};
use gw_core::encoding::sigmoid;
use gw_core::{History, Layer, Named, SplatState, apply_filter_3d};

use super::*;

/// A splat at `p` with scale `s`, opacity `alpha`, display color `rgb` and
/// view-dependent SH coefficients all `rest`.
struct S {
    p: Vec3,
    s: Vec3,
    alpha: f32,
    rgb: Vec3,
    rest: f32,
}

impl S {
    fn at(p: Vec3) -> Self {
        Self {
            p,
            s: Vec3::splat(0.1),
            alpha: 0.5,
            rgb: Vec3::splat(0.5),
            rest: 0.0,
        }
    }
}

const REST: usize = 9;

fn doc_of(splats: &[S]) -> Document {
    let mut cloud = SplatCloud::with_capacity(splats.len(), REST);
    for s in splats {
        cloud.positions.push(s.p.into());
        cloud.scales.push(s.s.ln().into());
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(logit(s.alpha));
        cloud
            .sh_dc
            .push(((s.rgb - Vec3::splat(0.5)) / SH_C0).into());
        cloud.sh_rest.extend([s.rest; REST]);
    }
    Document::new(cloud, "test")
}

fn decimate(
    doc: &mut Document,
    history: &mut History,
    settings: DecimateSettings,
) -> (usize, usize) {
    let source = DecimateSource::gather(doc).expect("splats to decimate");
    let command = source
        .decimate(&settings, &Progress::default())
        .expect("not cancelled");
    let counts = (command.decimated(), command.kept());
    make(history, doc, command);
    counts
}

/// Makes `command`'s edit through `history`.
fn make(history: &mut History, doc: &mut Document, command: DecimateSplats) {
    let named = Named::new("Decimate", command.edit(), doc);
    assert_eq!(history.apply(doc, named), Ok(true));
}

fn count(n: usize) -> DecimateSettings {
    DecimateSettings {
        budget: Budget::Count(n),
        ..DecimateSettings::default()
    }
}

fn live(doc: &Document) -> Vec<usize> {
    (0..doc.states().len())
        .filter(|&i| !doc.states()[i].is_deleted())
        .collect()
}

/// A `n` × `n` grid of splats `spacing` apart in the XZ plane.
fn grid(n: usize, spacing: f32) -> Vec<S> {
    (0..n * n)
        .map(|k| S::at(Vec3::new((k % n) as f32, 0.0, (k / n) as f32) * spacing))
        .collect()
}

/// Splat `i`'s covariance.
fn covariance(doc: &Document, i: usize) -> Mat3 {
    let [w, x, y, z] = doc.splats().rotations[i];
    let r = Mat3::from_quat(Quat::from_xyzw(x, y, z, w));
    let rs = r * Mat3::from_diagonal(Vec3::from(doc.splats().scales[i]).exp());
    rs * rs.transpose()
}

/// Splat `i`'s opacity at `p`, as rendered.
fn alpha_at(doc: &Document, i: usize, p: Vec3) -> f32 {
    let d = p - Vec3::from(doc.splats().positions[i]);
    let q = d.dot(covariance(doc, i).inverse() * d);
    sigmoid(doc.splats().opacities[i]) * (-0.5 * q).exp()
}

/// How much splat `i` covers seen face on (∝ α · its two widest scales).
fn coverage(doc: &Document, i: usize) -> f32 {
    let mut s = Vec3::from(doc.splats().scales[i]).exp().to_array();
    s.sort_by(|a, b| b.total_cmp(a));
    sigmoid(doc.splats().opacities[i]) * s[0] * s[1]
}

#[test]
fn stacked_splats_merge_into_one_covering_what_both_did() {
    let mut doc = doc_of(&[
        S {
            rest: 0.2,
            ..S::at(Vec3::ONE)
        },
        S {
            rest: 0.4,
            ..S::at(Vec3::ONE)
        },
    ]);
    let mut history = History::default();
    assert_eq!(decimate(&mut doc, &mut history, count(1)), (2, 1));
    let kept = live(&doc);
    assert_eq!(kept.len(), 1);
    let i = kept[0];
    assert!(Vec3::from(doc.splats().positions[i]).abs_diff_eq(Vec3::ONE, 1e-5));
    // Two layers of 50 % let 25 % through in the middle and more around it:
    // together they cover ∫ 1 − (1 − ½G)² = 7/8 of one opaque splat, not
    // twice one half-opaque one. (Within 5 %: refining matches the coverage
    // point by point, which one Gaussian can't do exactly, not its total.)
    let c = coverage(&doc, i) / 0.01;
    assert!((c - 0.875).abs() < 0.05, "{c}");
    assert!(alpha_at(&doc, i, Vec3::ONE) > 0.6);
    // SH rest averaged by mass (equal here).
    let splats = doc.splats();
    assert!(
        splats
            .sh_rest
            .row(i)
            .iter()
            .all(|&r| (r - 0.3).abs() < 1e-6)
    );
}

#[test]
fn merged_splats_keep_center_spread_and_coverage() {
    // Two equal splats 0.4 apart along X: the merged one sits in the middle,
    // spreads along X and covers what both did (they hardly overlap).
    let mut doc = doc_of(&[S::at(Vec3::ZERO), S::at(Vec3::new(0.4, 0.0, 0.0))]);
    decimate(&mut doc, &mut History::default(), count(1));
    let i = live(&doc)[0];
    assert!(Vec3::from(doc.splats().positions[i]).abs_diff_eq(Vec3::new(0.2, 0.0, 0.0), 1e-4));
    let cov = covariance(&doc, i);
    // At least as wide as moment matching (σ² + d²/4) along X.
    assert!(cov.x_axis.x >= 0.05 * 0.97, "{cov}");
    assert!(cov.x_axis.x > 2.0 * cov.y_axis.y, "{cov}");
    // Within 10 %: see `stacked_splats_merge_into_one_covering_what_both_did`.
    let c = coverage(&doc, i) / (2.0 * 0.5 * 0.01);
    assert!((c - 1.0).abs() < 0.1, "{c}");
}

#[test]
fn a_tiled_patch_stays_covered() {
    // A 5 × 5 tiling of flat opaque splats merged into one: moment matching
    // alone would leave only its middle opaque. The patch's edges stay over
    // half covered.
    let splats: Vec<S> = grid(5, 0.1)
        .into_iter()
        .map(|s| S {
            p: s.p - Vec3::new(0.2, 0.0, 0.2),
            s: Vec3::new(0.07, 0.001, 0.07),
            alpha: 0.99,
            ..s
        })
        .collect();
    let mut doc = doc_of(&splats);
    decimate(&mut doc, &mut History::default(), count(1));
    let i = live(&doc)[0];
    for p in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
        let alpha = alpha_at(&doc, i, p * 0.2);
        assert!(alpha > 0.5, "{alpha} at {p}");
    }
    // Still flat.
    let thin = Vec3::from(doc.splats().scales[i]).exp().min_element();
    assert!(thin < 0.01, "{thin}");
}

#[test]
fn budget_is_met_and_undo_restores_everything() {
    let mut doc = doc_of(&grid(40, 0.15));
    let original = doc.splats().clone();
    let mut history = History::default();
    let settings = DecimateSettings {
        budget: Budget::Share(0.1),
        ..DecimateSettings::default()
    };
    assert_eq!(decimate(&mut doc, &mut history, settings), (1600, 160));
    assert_eq!(live(&doc).len(), 160);
    let decimated = doc.splats().clone();

    history.undo(&mut doc);
    assert_eq!(live(&doc).len(), 1600);
    assert_eq!(doc.splats().positions, original.positions);
    assert_eq!(doc.splats().scales, original.scales);
    assert_eq!(doc.splats().opacities, original.opacities);
    assert_eq!(doc.splats().sh_rest, original.sh_rest);

    history.redo(&mut doc);
    assert_eq!(live(&doc).len(), 160);
    assert_eq!(doc.splats().positions, decimated.positions);
    assert_eq!(doc.splats().sh_rest, decimated.sh_rest);
}

#[test]
fn a_cloud_decimates_as_a_document_of_it_does() {
    let mut splats = grid(30, 0.15);
    // Colors and SH that vary, so averaging them shows.
    for (k, s) in splats.iter_mut().enumerate() {
        s.rgb = Vec3::new((k % 7) as f32 / 7.0, 0.5, (k % 5) as f32 / 5.0);
        s.rest = (k % 3) as f32 * 0.1;
    }
    let mut doc = doc_of(&splats);
    let cloud = doc.splats().clone();
    decimate(&mut doc, &mut History::default(), count(200));
    let expected = doc
        .splats()
        .subset(&live(&doc).iter().map(|&i| i as u32).collect::<Vec<_>>());
    let decimated = decimate_cloud(cloud, &count(200), Progress::default().span(0.0, 1.0))
        .expect("not cancelled");
    assert_eq!(decimated.len(), 200);
    assert_eq!(decimated.positions, expected.positions);
    assert_eq!(decimated.scales, expected.scales);
    assert_eq!(decimated.opacities, expected.opacities);
    assert_eq!(decimated.sh_dc, expected.sh_dc);
    assert_eq!(decimated.sh_rest, expected.sh_rest);
}

#[test]
fn overlapping_splats_merge_before_distinct_ones() {
    // A dense patch of overlapping gray splats and two lone colored ones:
    // the patch gives up splats, the lone ones are kept as they are.
    let mut splats = grid(20, 0.05);
    let lone = [
        S {
            rgb: Vec3::new(1.0, 0.0, 0.0),
            ..S::at(Vec3::new(3.0, 0.0, 0.0))
        },
        S {
            rgb: Vec3::new(0.0, 0.0, 1.0),
            ..S::at(Vec3::new(3.0, 0.0, 1.0))
        },
    ];
    splats.extend(lone);
    let mut doc = doc_of(&splats);
    let original = doc.splats().clone();
    decimate(&mut doc, &mut History::default(), count(50));
    for i in [400, 401] {
        assert!(!doc.states()[i].is_deleted());
        assert_eq!(doc.splats().positions[i], original.positions[i]);
        assert_eq!(doc.splats().sh_dc[i], original.sh_dc[i]);
    }
}

#[test]
fn color_detail_keeps_colors_apart() {
    // A checkerboard of red and blue: neighbours across are the other color,
    // ones on the diagonal the same. With color detail, merges stay within a
    // color; without, red and blue blend to purple.
    let splats: Vec<S> = grid(30, 0.1)
        .into_iter()
        .enumerate()
        .map(|(k, s)| {
            let red = (k % 30 + k / 30) % 2 == 0;
            S {
                rgb: if red { Vec3::X } else { Vec3::Z },
                ..s
            }
        })
        .collect();
    let saturation = |color_detail: f32| {
        let mut doc = doc_of(&splats);
        let settings = DecimateSettings {
            budget: Budget::Share(0.5),
            color_detail,
        };
        decimate(&mut doc, &mut History::default(), settings);
        let kept = live(&doc);
        let sum: f32 = kept
            .iter()
            .map(|&i| {
                let rgb = Vec3::splat(0.5) + Vec3::from(doc.splats().sh_dc[i]) * SH_C0;
                (rgb.x - rgb.z).abs()
            })
            .sum();
        sum / kept.len() as f32
    };
    let (with, without) = (saturation(2.0), saturation(0.0));
    assert!(with > 0.9, "{with}");
    assert!(without < with - 0.2, "{without} vs {with}");
}

#[test]
fn small_splats_with_detail_outlast_large_flat_ones() {
    // As a trained scene has them: large splats on a flat, even area, and
    // small ones where there's texture (noisy colors). Merging the texture's
    // loses detail, merging the flat area's loses nothing, so the texture's
    // colors are kept better than they would be if splats were merged by
    // how much they cover (small ones first).
    let flat: Vec<S> = grid(20, 0.2)
        .into_iter()
        .map(|s| S {
            s: Vec3::new(0.15, 0.01, 0.15),
            ..s
        })
        .collect();
    let mut seed = 1u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32
    };
    let texture: Vec<S> = grid(40, 0.05)
        .into_iter()
        .map(|s| S {
            p: s.p + Vec3::new(5.0, 0.0, 0.0),
            s: Vec3::new(0.04, 0.003, 0.04),
            rgb: Vec3::new(noise(), noise(), noise()) * 0.6 + Vec3::splat(0.2),
            ..s
        })
        .collect();
    let (n_flat, n_texture) = (flat.len(), texture.len());
    let mut doc = doc_of(&flat.into_iter().chain(texture).collect::<Vec<_>>());
    // The texture's colors at points between its splats' centers.
    let points: Vec<(f32, f32)> = (0..30 * 30)
        .map(|k| (5.1 + (k % 30) as f32 * 0.06, 0.1 + (k / 30) as f32 * 0.06))
        .collect();
    let colors = |doc: &Document| -> Vec<Vec3> {
        points
            .iter()
            .map(|&(x, z)| color_from_above(doc, x, z))
            .collect()
    };
    let before = colors(&doc);
    decimate(
        &mut doc,
        &mut History::default(),
        count((n_flat + n_texture) / 2),
    );
    let error = before
        .iter()
        .zip(colors(&doc))
        .map(|(a, b)| (*a - b).length_squared())
        .sum::<f32>()
        / points.len() as f32;
    let kept_flat = live(&doc).iter().filter(|&&i| i < n_flat).count();
    println!(
        "texture: color error {:.4}, kept {:.2} of the flat area's splats",
        error.sqrt(),
        kept_flat as f32 / n_flat as f32
    );
    // Merged by how much they cover, as Runnalls' cost does, ~0.035.
    assert!(error.sqrt() < 0.031, "{}", error.sqrt());
}

#[test]
fn splats_merge_only_within_their_layer_and_selection() {
    // Two layers with splats in the same places, and one more splat that's
    // not selected: it stays, and no group mixes layers.
    let mut splats = grid(10, 0.1);
    splats.extend(grid(10, 0.1));
    splats.push(S::at(Vec3::ZERO));
    let mut doc = doc_of(&splats);
    doc.add_layer(
        Layer::new("second"),
        gw_core::SplatCloud::default(),
        gw_core::SplatState::default(),
        usize::MAX,
    );
    doc.move_to_layer(&(100..200).collect::<Vec<u32>>(), 1);
    doc.set_flags(&(0..200).collect::<Vec<u32>>(), SplatState::SELECTED, true);
    let original = doc.splats().clone();
    let source = DecimateSource::gather(&doc).unwrap();
    assert!(source.from_selection);
    let command = source.decimate(&count(20), &Progress::default()).unwrap();
    for group in command.groups() {
        let layer = doc.layer_of()[group[0] as usize];
        assert!(group.iter().all(|&i| doc.layer_of()[i as usize] == layer));
        assert!(!group.contains(&200));
    }
    make(&mut History::default(), &mut doc, command);
    assert_eq!(live(&doc).len(), 21);
    assert_eq!(doc.splats().positions[200], original.positions[200]);
}

#[test]
fn with_nothing_selected_only_the_layer_asked_is_merged() {
    let mut splats = grid(10, 0.1);
    splats.extend(grid(10, 0.1));
    let mut doc = doc_of(&splats);
    doc.add_layer(
        Layer::new("second"),
        gw_core::SplatCloud::default(),
        gw_core::SplatState::default(),
        usize::MAX,
    );
    doc.move_to_layer(&(100..200).collect::<Vec<u32>>(), 1);
    let source = DecimateSource::gather_in(&doc, 1).unwrap();
    assert!(!source.from_selection);
    let command = source.decimate(&count(20), &Progress::default()).unwrap();
    make(&mut History::default(), &mut doc, command);
    let kept = live(&doc);
    assert_eq!(
        kept.iter().filter(|&&i| doc.layer_of()[i] == 0).count(),
        100
    );
    assert_eq!(kept.len(), 120);
}

#[test]
fn stops_when_nothing_is_left_to_merge() {
    // One splat per layer: nothing can merge.
    let mut doc = doc_of(&[S::at(Vec3::ZERO), S::at(Vec3::ZERO)]);
    doc.add_layer(
        Layer::new("second"),
        gw_core::SplatCloud::default(),
        gw_core::SplatState::default(),
        usize::MAX,
    );
    doc.move_to_layer(&[1], 1);
    let source = DecimateSource::gather(&doc).unwrap();
    let command = source.decimate(&count(1), &Progress::default()).unwrap();
    assert_eq!(command.kept(), 2);
    assert_eq!(command.groups().count(), 0);
}

#[test]
fn cancelling_stops_the_work() {
    let doc = doc_of(&grid(10, 0.1));
    let source = DecimateSource::gather(&doc).unwrap();
    let progress = Progress::default();
    progress.cancel();
    assert!(source.decimate(&count(10), &progress).is_err());
}

/// How much the live splats of `doc` cover the point `(x, z)` seen along
/// -Y, composited as rendered.
fn seen_from_above(doc: &Document, x: f32, z: f32) -> f32 {
    let mut clear = 1.0;
    for i in live(doc) {
        let c = covariance(doc, i);
        let p = Vec3::from(doc.splats().positions[i]);
        let d = Vec2::new(x - p.x, z - p.z);
        let (a, b, cc) = (c.x_axis.x, c.x_axis.z, c.z_axis.z);
        let det = a * cc - b * b;
        let q = (cc * d.x * d.x - 2.0 * b * d.x * d.y + a * d.y * d.y) / det;
        clear *= 1.0 - sigmoid(doc.splats().opacities[i]) * (-0.5 * q).exp();
    }
    1.0 - clear
}

/// Minimum and mean of [`seen_from_above`] over a square from `lo` to `hi`.
fn seen_range(doc: &Document, lo: f32, hi: f32) -> (f32, f32) {
    let n = 60;
    let (mut min, mut sum) = (1.0f32, 0.0);
    for k in 0..n * n {
        let t = |i: usize| lo + (hi - lo) * i as f32 / (n - 1) as f32;
        let c = seen_from_above(doc, t(k % n), t(k / n));
        min = min.min(c);
        sum += c;
    }
    (min, sum / (n * n) as f32)
}

#[test]
fn a_decimated_wall_stays_solid() {
    // Splats as a mesh bake makes them: flat discs 0.7 spacings wide, 95 %
    // opaque. Merged ten to one, each merged splat must count on its
    // neighbours to fill between them, or the wall turns into dots.
    let splats: Vec<S> = grid(60, 0.1)
        .into_iter()
        .map(|s| S {
            s: Vec3::new(0.07, 0.007, 0.07),
            alpha: 0.95,
            ..s
        })
        .collect();
    let mut doc = doc_of(&splats);
    let before = seen_range(&doc, 1.0, 5.0);
    assert!(before.0 > 0.98, "{before:?}");
    let settings = DecimateSettings {
        budget: Budget::Share(0.1),
        ..DecimateSettings::default()
    };
    decimate(&mut doc, &mut History::default(), settings);
    let (min, mean) = seen_range(&doc, 1.0, 5.0);
    println!("decimated wall: min {min:.3}, mean {mean:.3}");
    assert!(mean > 0.97, "{mean}");
    assert!(min > 0.93, "{min}");
    // Not much spills over the wall's edge (the last splats are at 5.9).
    let outside = seen_from_above(&doc, 3.0, 6.2);
    assert!(outside < 0.05, "{outside}");
}

/// The color of the live splats of `doc` at `(x, z)`, seen along -Y: each
/// splat's color weighted by how much it covers there (the splats are all
/// in one plane, so none is in front).
fn color_from_above(doc: &Document, x: f32, z: f32) -> Vec3 {
    let (mut sum, mut total) = (Vec3::ZERO, 0.0);
    for i in live(doc) {
        let c = covariance(doc, i);
        let p = Vec3::from(doc.splats().positions[i]);
        let d = Vec2::new(x - p.x, z - p.z);
        let (a, b, cc) = (c.x_axis.x, c.x_axis.z, c.z_axis.z);
        let det = a * cc - b * b;
        let q = (cc * d.x * d.x - 2.0 * b * d.x * d.y + a * d.y * d.y) / det;
        let w = sigmoid(doc.splats().opacities[i]) * (-0.5 * q).exp();
        sum += (Vec3::splat(0.5) + Vec3::from(doc.splats().sh_dc[i]) * SH_C0) * w;
        total += w;
    }
    sum / total.max(1e-12)
}

/// Split by layer for a refine and put back untrained, a decimation does
/// what it does unrefined; the splats a refine drops are deleted too, and
/// undo brings everything back. Each layer's part has its own originals,
/// and keeps the merged splats and those in no group.
#[test]
fn a_refine_split_by_layer_puts_back_what_it_trained() {
    let mut splats = grid(10, 0.1);
    splats.extend(grid(10, 0.1));
    // Far from the rest: in no group.
    splats.push(S::at(Vec3::splat(50.0)));
    for (k, s) in splats.iter_mut().enumerate() {
        s.rgb = Vec3::new((k % 7) as f32 / 7.0, 0.5, (k % 5) as f32 / 5.0);
        s.rest = (k % 3) as f32 * 0.1;
    }
    let build = || {
        let mut doc = doc_of(&splats);
        doc.add_layer(
            Layer::new("second"),
            gw_core::SplatCloud::default(),
            gw_core::SplatState::default(),
            usize::MAX,
        );
        doc.move_to_layer(&(100..201).collect::<Vec<u32>>(), 1);
        doc
    };
    let doc = build();
    let original = doc.splats().clone();
    let source = DecimateSource::gather(&doc).unwrap();
    let originals = source.originals(&doc);
    let settings = count(40);
    let command = source.decimate(&settings, &Progress::default()).unwrap();

    let mut plain = build();
    let unrefined = source.decimate(&settings, &Progress::default()).unwrap();
    make(&mut History::default(), &mut plain, unrefined);

    let layers = command.refine_layers(&source, &originals);
    assert_eq!(layers.iter().map(|l| l.layer).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(layers[0].originals.len(), 100);
    assert_eq!(layers[1].originals.len(), 101);
    assert_eq!(
        layers.iter().map(|l| l.kept.len()).sum::<usize>(),
        command.kept()
    );
    assert!(
        layers[1].indices.contains(&200),
        "the lone splat is trained too"
    );
    for l in &layers {
        assert_eq!(l.kept.len(), l.indices.len());
        assert_eq!(l.kept.sh_rest_count(), REST);
        assert!(
            l.indices
                .iter()
                .all(|&i| usize::from(doc.layer_of()[i as usize]) == l.layer)
        );
    }

    let untrained = layers.iter().map(|l| (l.indices.clone(), l.kept.clone()));
    let same = command.refine_layers(&source, &originals);
    let command = command.refined(untrained, Vec::new(), originals.layout());
    let mut history = History::default();
    let mut refined = build();
    make(&mut history, &mut refined, command);
    assert_eq!(live(&refined), live(&plain));
    for i in live(&plain) {
        assert_eq!(refined.splats().positions[i], plain.splats().positions[i]);
        assert_eq!(refined.splats().scales[i], plain.splats().scales[i]);
        assert_eq!(refined.splats().sh_dc[i], plain.splats().sh_dc[i]);
        let rest = |d: &Document| d.splats().sh_rest.row(i).to_vec();
        for (a, b) in rest(&refined).iter().zip(rest(&plain)) {
            assert!((a - b).abs() < 1e-6, "{a} {b}");
        }
    }

    // Dropping one of those kept: it's deleted too, and undo restores all.
    let dropped = same[0].indices[0];
    let kept = same.iter().map(|l| {
        let keep: Vec<usize> = (0..l.indices.len())
            .filter(|&k| l.indices[k] != dropped)
            .collect();
        let picks: Vec<u32> = keep.iter().map(|&k| k as u32).collect();
        (
            keep.iter().map(|&k| l.indices[k]).collect(),
            l.kept.subset(&picks),
        )
    });
    let source = DecimateSource::gather(&doc).unwrap();
    let command = source
        .decimate(&settings, &Progress::default())
        .unwrap()
        .refined(kept, vec![dropped], originals.layout());
    assert_eq!(command.kept(), live(&plain).len() - 1);
    let mut doc2 = build();
    let mut history = History::default();
    make(&mut history, &mut doc2, command);
    assert!(doc2.states()[dropped as usize].is_deleted());
    assert_eq!(live(&doc2).len(), live(&plain).len() - 1);
    history.undo(&mut doc2);
    assert_eq!(live(&doc2).len(), 201);
    assert_eq!(doc2.splats().positions, original.positions);
    assert_eq!(doc2.splats().sh_rest, original.sh_rest);
}

/// A splat's 3D filter is baked into it for training, and the refined
/// splats written back have none left, as the document still has filters.
#[test]
fn a_refine_bakes_in_the_3d_filter() {
    let mut doc = doc_of(&grid(6, 0.1));
    // Far from the rest, with a filter: in no group.
    let mut lone = doc_of(&[S::at(Vec3::splat(50.0))]).splats().clone();
    lone.filter_3d = Some(vec![0.05].into());
    let mut cloud = doc.splats().clone();
    cloud.filter_3d = Some(vec![0.0; cloud.len()].into());
    cloud.append(&lone);
    doc = Document::new(cloud, "test");
    let source = DecimateSource::gather(&doc).unwrap();
    let originals = source.originals(&doc);
    let command = source.decimate(&count(10), &Progress::default()).unwrap();
    let layers = command.refine_layers(&source, &originals);
    let l = &layers[0];
    let k = l
        .indices
        .iter()
        .position(|&i| i == 36)
        .expect("the lone splat");
    assert!(l.kept.filter_3d.is_none());
    let (scale, dim) = apply_filter_3d(doc.splats().scales[36], 0.05);
    assert_eq!(l.kept.scales[k], <[f32; 3]>::from(scale.ln()));
    let alpha = sigmoid(l.kept.opacities[k]);
    assert!((alpha - 0.5 * dim).abs() < 1e-5, "{alpha}");
    assert_eq!(originals_filter(&l.originals), Some(0.05));

    let trained = layers.iter().map(|l| (l.indices.clone(), l.kept.clone()));
    assert!(originals.layout().filter);
    let command = command.refined(trained, Vec::new(), originals.layout());
    make(&mut History::default(), &mut doc, command);
    assert_eq!(doc.splats().filter_3d.as_ref().unwrap()[36], 0.0);
    assert_eq!(doc.splats().scales[36], <[f32; 3]>::from(scale.ln()));
}

/// The filter of the last of `cloud`'s splats.
fn originals_filter(cloud: &SplatCloud) -> Option<f32> {
    cloud.filter_3d.as_ref().and_then(|f| f.last().copied())
}
