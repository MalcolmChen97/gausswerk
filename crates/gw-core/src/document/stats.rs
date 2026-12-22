//! Counts of splats by state, and the shape of the selection, each summed
//! over ranges of splats in parallel and put together.

use glam::{DMat3, DVec3, Mat3, Vec3};

/// The shape of the selection: see
/// [`Snapshot::selection_stats`](super::Snapshot::selection_stats).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectionStats {
    pub count: usize,
    /// World-space bounding box of the selected splats' centers.
    pub min: Vec3,
    pub max: Vec3,
    pub mean: Vec3,
    /// Covariance of the centers: how they spread along each direction.
    pub covariance: Mat3,
}

impl SelectionStats {
    /// Whether `other` describes the same selection up to float rounding
    /// (such as after a transform and its undo, which applies the inverse).
    pub fn same_as(&self, other: &SelectionStats) -> bool {
        let extent = (self.max - self.min).length().max(1e-6);
        let eps = extent * 1e-4;
        self.count == other.count
            && self.min.abs_diff_eq(other.min, eps)
            && self.max.abs_diff_eq(other.max, eps)
            && self.mean.abs_diff_eq(other.mean, eps)
            && self.covariance.abs_diff_eq(other.covariance, eps * extent)
    }
}

/// Sums of points for [`SelectionStats`], made in one pass.
#[derive(Default)]
pub(super) struct StatsSum {
    min: Vec3,
    max: Vec3,
    pub(super) count: usize,
    // Sums for the mean and second moments, in f64 (millions of terms),
    // relative to the first point to avoid cancellation far from the origin.
    origin: Option<Vec3>,
    sum: DVec3,
    sum_sq: DMat3,
}

impl StatsSum {
    pub(super) fn add(&mut self, p: Vec3) {
        let origin = *self.origin.get_or_insert(p);
        if self.count == 0 {
            (self.min, self.max) = (p, p);
        }
        self.min = self.min.min(p);
        self.max = self.max.max(p);
        let d = (p - origin).as_dvec3();
        self.count += 1;
        self.sum += d;
        self.sum_sq += outer(d, d);
    }

    /// Adds the points summed in `other` (made relative to its own origin).
    pub(super) fn merge(mut self, other: StatsSum) -> StatsSum {
        let Some(theirs) = other.origin else {
            return self;
        };
        let Some(ours) = self.origin else {
            return other;
        };
        // Their points are `d + shift` from our origin.
        let shift = (theirs - ours).as_dvec3();
        let n = other.count as f64;
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
        self.count += other.count;
        self.sum += other.sum + shift * n;
        self.sum_sq += other.sum_sq
            + outer(other.sum, shift)
            + outer(shift, other.sum)
            + outer(shift, shift) * n;
        self
    }

    pub(super) fn finish(self) -> Option<SelectionStats> {
        let origin = self.origin?;
        let n = self.count as f64;
        let mean = self.sum / n;
        let covariance = self.sum_sq * (1.0 / n) - outer(mean, mean);
        Some(SelectionStats {
            count: self.count,
            min: self.min,
            max: self.max,
            mean: origin + mean.as_vec3(),
            covariance: covariance.as_mat3(),
        })
    }
}

/// The matrix `a bᵀ` (column `j` is `a * b[j]`).
pub(super) fn outer(a: DVec3, b: DVec3) -> DMat3 {
    DMat3::from_cols(a * b.x, a * b.y, a * b.z)
}

/// Splat counts by state (see
/// [`Snapshot::state_counts`](super::Snapshot::state_counts)).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StateCounts {
    /// As [`Snapshot::selected_count`](super::Snapshot::selected_count).
    pub selected: usize,
    /// Deleted, or in a deleted layer.
    pub deleted: usize,
    /// Hidden and not deleted.
    pub hidden: usize,
    /// Locked and not deleted.
    pub locked: usize,
}

impl std::ops::Add for StateCounts {
    type Output = StateCounts;

    fn add(self, o: StateCounts) -> StateCounts {
        StateCounts {
            selected: self.selected + o.selected,
            deleted: self.deleted + o.deleted,
            hidden: self.hidden + o.hidden,
            locked: self.locked + o.locked,
        }
    }
}
