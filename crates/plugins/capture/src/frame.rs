//! Finding where a capture sits relative to its layer's splats when they
//! don't line up as trained: a trainer or the user turned the splats (Y-up
//! to Z-up), recentred or rescaled them. Tries the 24 turns that take axes
//! onto axes, each about the origin, with the centers matched, and with the
//! sizes matched too; scores each by the share of sparse points with a splat
//! nearby, then refines the best few by ICP (nearest splat center per point,
//! [`gw_core::align::fit_pairs`] on the close pairs, repeated).

// gw-core and glam come through the plugin API, as for any plugin.
use gw_plugin_api::{glam, gw_core};

use glam::{DMat3, DQuat, DVec3, Vec3};

use gw_core::align::fit_pairs;
use gw_core::capture::{Capture, Similarity};
use gw_core::kdtree::{KdTree, Nearest};
use gw_core::progress::{Cancelled, Span};

/// Points each candidate is first scored with.
const SCORE_POINTS: usize = 2000;
/// Points ICP pairs up each round.
const FIT_POINTS: usize = 5000;
/// Points the finalists are scored with.
const CHECK_POINTS: usize = 20_000;
/// Splat centers searched (evenly picked).
const TREE_CENTERS: usize = 1_000_000;
/// Candidates refined by ICP.
const REFINED: usize = 6;
const ICP_ROUNDS: usize = 12;
/// A refined frame must beat the exact turn it came from by this much:
/// trainers turn by exact quarter turns, which ICP only gets close to.
const REFINED_MARGIN: f32 = 0.03;

/// The frame found: the move to apply to the capture as it is now
/// ([`Capture::moved`]), and the share of its points that then lie on splats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameFit {
    pub delta: Similarity,
    pub share: f32,
}

/// The 24 rotations that take the axes onto (signed) axes, the identity
/// first.
pub fn axis_rotations() -> Vec<DQuat> {
    let mut out = Vec::with_capacity(24);
    for perm in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        for signs in 0..8 {
            let column = |k: usize| {
                let mut v = DVec3::ZERO;
                v[perm[k]] = if signs >> k & 1 == 1 { -1.0 } else { 1.0 };
                v
            };
            let m = DMat3::from_cols(column(0), column(1), column(2));
            if m.determinant() > 0.0 {
                out.push(DQuat::from_mat3(&m).normalize());
            }
        }
    }
    out
}

/// The splat centers, searchable.
struct Splats {
    tree: KdTree,
    positions: Vec<Vec3>,
}

impl Splats {
    /// The distance to the splat center nearest `q`, and that center, if
    /// one is within `radius`.
    fn nearest(&self, q: Vec3, radius: f32) -> Option<(f32, Vec3)> {
        let mut found = Nearest::<1>::within(radius);
        self.tree.nearest(q, u32::MAX, &mut found);
        let p = self.positions[found.ids().next()? as usize];
        Some((p.distance(q), p))
    }

    /// The share of `points`, moved by `sim`, with a splat center within
    /// `tol`, among those with one within 8 `tol` (the region the splats
    /// cover; all of them if hardly any are there), as
    /// [`Capture::alignment`] counts.
    fn score(&self, sim: &Similarity, points: &[Vec3], tol: f32) -> f32 {
        let (mut checked, mut near) = (0usize, 0usize);
        for p in points {
            let q = sim.point(p.as_dvec3()).as_vec3();
            if let Some((d, _)) = self.nearest(q, 8.0 * tol) {
                checked += 1;
                near += (d < tol) as usize;
            }
        }
        let checked = if checked * 20 < points.len() {
            points.len()
        } else {
            checked
        };
        near as f32 / checked.max(1) as f32
    }

    /// Refines `start` by ICP: each round pairs the moved points with their
    /// nearest splat centers within a shrinking reach and fits the move
    /// taking them there (rescaling only if `with_scale`).
    fn refine(&self, start: Similarity, points: &[Vec3], tol: f32, with_scale: bool) -> Similarity {
        let mut sim = start;
        let mut reach = 16.0 * tol;
        for _ in 0..ICP_ROUNDS {
            let (mut subject, mut reference) = (Vec::new(), Vec::new());
            for p in points {
                let q = sim.point(p.as_dvec3()).as_vec3();
                if let Some((_, s)) = self.nearest(q, reach) {
                    subject.push(q);
                    reference.push(s);
                }
            }
            if subject.len() < 50 {
                break;
            }
            let Ok(fit) = fit_pairs(&subject, &reference, with_scale) else {
                break;
            };
            let m = fit.motion;
            sim = sim.then(&Similarity {
                scale: m.scale as f64,
                rotation: m.rotation.as_dquat(),
                translation: m.translation.as_dvec3(),
            });
            reach = (reach * 0.6).max(2.0 * tol);
        }
        sim
    }
}

/// Up to `n` of `items`, evenly picked.
fn spread<T: Copy>(items: &[T], n: usize) -> Vec<T> {
    let step = items.len().div_ceil(n.max(1)).max(1);
    items.iter().step_by(step).copied().collect()
}

/// Finds the move that best lines `capture` up with the splats at
/// `splat_centers` (layer space). `None` without enough points or splats.
pub fn find_frame(
    capture: &Capture,
    splat_centers: &[[f32; 3]],
    progress: Span,
) -> Result<Option<FrameFit>, Cancelled> {
    let reliable: Vec<Vec3> = (0..capture.points.len())
        .filter(|&i| capture.points.is_reliable(i))
        .map(|i| capture.points.positions[i])
        .collect();
    let check = spread(&reliable, CHECK_POINTS);
    let centers = spread(splat_centers, TREE_CENTERS);
    if check.len() < 100 || centers.len() < 100 {
        return Ok(None);
    }
    let as_arrays: Vec<[f32; 3]> = check.iter().map(|p| p.to_array()).collect();
    let (Some((p_center, p_radius)), Some((s_center, s_radius))) = (
        gw_core::bounds::robust_bounds(&as_arrays),
        gw_core::bounds::robust_bounds(&centers),
    ) else {
        return Ok(None);
    };
    progress.set(0.05)?;
    let positions: Vec<Vec3> = centers.iter().map(|&c| Vec3::from(c)).collect();
    let indexed = positions
        .iter()
        .enumerate()
        .map(|(i, &p)| (p, i as u32))
        .collect();
    let splats = Splats {
        tree: KdTree::new(indexed),
        positions,
    };
    progress.set(0.2)?;
    let tol = s_radius / 200.0;
    let score_points = spread(&check, SCORE_POINTS);
    let fit_points = spread(&check, FIT_POINTS);
    let (p_center, s_center) = (p_center.as_dvec3(), s_center.as_dvec3());
    let size = (s_radius / p_radius) as f64;

    // Every turn about the origin, with the centers matched, and with the
    // sizes matched too.
    let mut candidates: Vec<(Similarity, f32)> = Vec::new();
    for rotation in axis_rotations() {
        for scale in [None, Some(1.0), Some(size)] {
            let sim = Similarity {
                scale: scale.unwrap_or(1.0),
                rotation,
                translation: match scale {
                    None => DVec3::ZERO,
                    Some(s) => s_center - rotation * (p_center * s),
                },
            };
            // Scored loosely: a turn that's nearly right should still rank
            // high enough for ICP to finish it.
            candidates.push((sim, splats.score(&sim, &score_points, 4.0 * tol)));
        }
        progress.set(0.2 + 0.3 * candidates.len() as f32 / 72.0)?;
    }
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    candidates.truncate(REFINED);

    // The finalists: each candidate as it is and refined.
    let mut best: Option<FrameFit> = None;
    for (k, &(start, _)) in candidates.iter().enumerate() {
        let exact = splats.score(&start, &check, tol);
        let rescaled = (start.scale - 1.0).abs() > 1e-9;
        let refined = splats.refine(start, &fit_points, tol, rescaled);
        let refined_share = splats.score(&refined, &check, tol);
        let fit = if refined_share > exact + REFINED_MARGIN {
            FrameFit {
                delta: refined,
                share: refined_share,
            }
        } else {
            FrameFit {
                delta: start,
                share: exact,
            }
        };
        if best.is_none_or(|b| fit.share > b.share) {
            best = Some(fit);
        }
        progress.set(0.5 + 0.5 * (k + 1) as f32 / candidates.len() as f32)?;
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gw_core::capture::SparsePoints;

    /// Points on three walls of a box, as reliable sparse points.
    fn room() -> Capture {
        let mut positions = Vec::new();
        for i in 0..6000 {
            let f = |k: f32| (i as f32 * k).fract();
            let (a, b) = (f(0.618) * 4.0, f(0.414) * 3.0);
            positions.push(match i % 3 {
                0 => Vec3::new(a, b, 0.0),
                1 => Vec3::new(0.0, b, a * 0.5),
                _ => Vec3::new(a, 0.0, b * 0.7),
            });
        }
        let n = positions.len();
        Capture {
            points: SparsePoints {
                positions,
                colors: vec![[0; 3]; n],
                errors: vec![0.5; n],
                tracks: vec![5; n],
            },
            ..Default::default()
        }
    }

    fn splats_at(capture: &Capture, sim: &Similarity) -> Vec<[f32; 3]> {
        capture
            .points
            .positions
            .iter()
            .map(|p| sim.point(p.as_dvec3()).as_vec3().to_array())
            .collect()
    }

    fn find(capture: &Capture, centers: &[[f32; 3]]) -> FrameFit {
        let progress = gw_core::progress::Progress::default();
        find_frame(capture, centers, progress.span(0.0, 1.0))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn there_are_24_distinct_axis_rotations() {
        let all = axis_rotations();
        assert_eq!(all.len(), 24);
        assert_eq!(all[0], DQuat::IDENTITY);
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!(a.angle_between(*b) > 1.0);
            }
        }
    }

    #[test]
    fn a_quarter_turn_is_found_exactly() {
        let capture = room();
        // Y-up to Z-up: a quarter turn about X.
        let turn = Similarity {
            rotation: DQuat::from_rotation_x(std::f64::consts::FRAC_PI_2),
            ..Similarity::IDENTITY
        };
        let fit = find(&capture, &splats_at(&capture, &turn));
        assert!(fit.share > 0.95, "{fit:?}");
        assert!(fit.delta.abs_diff_eq(&turn, 1e-9, 1e-9, 1e-9), "{fit:?}");
        // Already lined up: the identity.
        let fit = find(&capture, &splats_at(&capture, &Similarity::IDENTITY));
        assert!(
            fit.delta
                .abs_diff_eq(&Similarity::IDENTITY, 1e-9, 1e-9, 1e-9)
        );
    }

    #[test]
    fn turned_rescaled_and_shifted_splats_are_refined_onto() {
        let capture = room();
        let moved = Similarity {
            scale: 2.5,
            rotation: DQuat::from_rotation_z(-std::f64::consts::FRAC_PI_2)
                * DQuat::from_rotation_x(0.02),
            translation: DVec3::new(10.0, -3.0, 1.0),
        };
        let fit = find(&capture, &splats_at(&capture, &moved));
        assert!(fit.share > 0.9, "{fit:?}");
        assert!(
            fit.delta.abs_diff_eq(&moved, 0.01, 0.01, 0.1),
            "{fit:?} vs {moved:?}"
        );
    }

    /// `GAUSSWERK_TEST_CAPTURE=<dataset folder> GAUSSWERK_TEST_SPLATS=<.ply>
    /// cargo test --release -p gw-plugin-capture -- --ignored --nocapture real_frame`
    /// finds the frame that lines the capture up with the splats, then again
    /// with the capture given a quarter turn about X, which it must undo.
    #[test]
    #[ignore]
    fn real_frame() {
        let (Ok(dir), Ok(ply)) = (
            std::env::var("GAUSSWERK_TEST_CAPTURE"),
            std::env::var("GAUSSWERK_TEST_SPLATS"),
        ) else {
            eprintln!("GAUSSWERK_TEST_CAPTURE or GAUSSWERK_TEST_SPLATS not set");
            return;
        };
        let progress = gw_core::progress::Progress::default();
        let capture =
            gw_io::capture::read_capture(std::path::Path::new(&dir), progress.span(0.0, 1.0))
                .unwrap();
        let splats = gw_io::read_splat_ply(&std::fs::read(&ply).unwrap()).unwrap();
        let stride = splats.positions.len().div_ceil(4_000_000).max(1);
        let centers: Vec<[f32; 3]> = splats.positions.iter().step_by(stride).copied().collect();
        drop(splats);
        eprintln!("as read: {:?}", capture.alignment(&centers));

        let start = std::time::Instant::now();
        let fit = find_frame(&capture, &centers, progress.span(0.0, 1.0))
            .unwrap()
            .unwrap();
        let moved = capture.moved(&fit.delta);
        eprintln!(
            "found {fit:?} in {:.2?}: {:?}",
            start.elapsed(),
            moved.alignment(&centers)
        );

        let turn = gw_core::capture::Similarity {
            rotation: DQuat::from_rotation_x(std::f64::consts::FRAC_PI_2),
            ..gw_core::capture::Similarity::IDENTITY
        };
        let turned = moved.moved(&turn);
        let fit = find_frame(&turned, &centers, progress.span(0.0, 1.0))
            .unwrap()
            .unwrap();
        eprintln!("after a quarter turn: {fit:?}");
        let back = turned.moved(&fit.delta).frame;
        assert!(
            back.abs_diff_eq(&moved.frame, 1e-3, 1e-3, 1e-3 * fit.delta.scale),
            "{back:?} vs {:?}",
            moved.frame
        );
    }
}
