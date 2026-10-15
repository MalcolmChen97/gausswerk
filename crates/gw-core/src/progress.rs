//! Progress reporting and cancellation for long-running work, such as a
//! fill that runs on a worker thread while the UI stays responsive.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Shared between long-running work and whoever watches it: the work reports
/// how far along it is and checks whether it should stop.
///
/// Cloning gives another handle to the same state (it's an `Arc` inside),
/// so the UI can keep one while a worker thread owns another.
#[derive(Clone, Debug, Default)]
pub struct Progress(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    /// The fraction done (0..=1), as `f32` bits: there is no `AtomicF32`.
    done: AtomicU32,
    cancelled: AtomicBool,
}

/// The work was asked to stop ([`Progress::cancel`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

impl Progress {
    /// Records that `fraction` (0..=1) of the work is done, and returns
    /// `Err(Cancelled)` if it should stop, so work can bail out with `?`.
    ///
    /// Progress never goes back: when parts of the work run on several
    /// threads at once (one finishing a step while another starts the
    /// next), the furthest along is kept, so the bar doesn't flicker.
    pub fn set(&self, fraction: f32) -> Result<(), Cancelled> {
        let fraction = fraction.clamp(0.0, 1.0);
        // Non-negative floats order the same as their bit patterns do as
        // integers, so the larger fraction is the larger `u32`. Relaxed: the
        // value is only shown, nothing else is synchronized by it.
        self.0.done.fetch_max(fraction.to_bits(), Ordering::Relaxed);
        self.check()
    }

    /// `Err(Cancelled)` if the work should stop.
    pub fn check(&self) -> Result<(), Cancelled> {
        if self.is_cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }

    /// The fraction done, as last reported.
    pub fn fraction(&self) -> f32 {
        f32::from_bits(self.0.done.load(Ordering::Relaxed))
    }

    /// Asks the work to stop at its next check.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    /// A view of `start..end` of this progress: a step of a larger job reports
    /// 0..=1 for itself through it.
    pub fn span(&self, start: f32, end: f32) -> Span<'_> {
        Span {
            progress: self,
            start,
            end,
        }
    }
}

/// Part of a [`Progress`], see [`Progress::span`].
#[derive(Clone, Copy, Debug)]
pub struct Span<'a> {
    progress: &'a Progress,
    start: f32,
    end: f32,
}

impl Span<'_> {
    /// Records that `fraction` of this part is done; see [`Progress::set`].
    pub fn set(&self, fraction: f32) -> Result<(), Cancelled> {
        let fraction = fraction.clamp(0.0, 1.0);
        self.progress
            .set(self.start + (self.end - self.start) * fraction)
    }

    pub fn check(&self) -> Result<(), Cancelled> {
        self.progress.check()
    }

    /// A view of `start..end` of this part, like [`Progress::span`].
    pub fn span(&self, start: f32, end: f32) -> Span<'_> {
        let at = |f: f32| self.start + (self.end - self.start) * f;
        Span {
            progress: self.progress,
            start: at(start),
            end: at(end),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_progress_and_cancellation() {
        let progress = Progress::default();
        let worker = progress.clone();
        assert_eq!(worker.set(0.25), Ok(()));
        assert_eq!(progress.fraction(), 0.25);
        progress.span(0.5, 1.0).set(0.5).unwrap();
        assert_eq!(worker.fraction(), 0.75);
        progress.cancel();
        assert_eq!(worker.set(0.9), Err(Cancelled));
        assert_eq!(worker.check(), Err(Cancelled));
    }

    #[test]
    fn progress_never_goes_back() {
        // A worker still finishing step 1 reports after the main thread has
        // moved on to step 2: the bar stays on step 2.
        let progress = Progress::default();
        let (step1, step2) = (progress.span(0.0, 0.5), progress.span(0.5, 1.0));
        step2.set(0.2).unwrap();
        step1.set(0.9).unwrap();
        assert_eq!(progress.fraction(), 0.6);
        step1.set(1.0).unwrap();
        step2.set(0.5).unwrap();
        assert_eq!(progress.fraction(), 0.75);
    }
}
