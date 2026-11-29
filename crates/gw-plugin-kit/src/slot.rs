//! [`Slot`]: a value a job hands back to the panel or tool that started it.

use std::sync::{Arc, Mutex, PoisonError};

/// A value a job hands back to the panel or tool that started it. The panel
/// keeps one and moves a clone into the job's [`JobOutput::hand_back`],
/// which [`put`](Self::put)s the result; the panel reads it on the frames
/// after, or in its `answered` to [`Request::JobEnded`].
/// Clones share the value.
///
/// `hand_back` runs on the UI thread, as the panel does, so the lock inside
/// is never waited for: the threaded web build traps a UI thread that waits
/// for one a worker holds. Put a value only from `hand_back`, never from the
/// job's work itself.
///
/// [`JobOutput::hand_back`]: gw_plugin_api::JobOutput::hand_back
/// [`Request::JobEnded`]: gw_plugin_api::Request::JobEnded
pub struct Slot<T>(Arc<Mutex<Option<T>>>);

// By hand: derived, they would ask `T` to be `Clone` and `Default` too.
impl<T> Clone for Slot<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }
}

impl<T> Slot<T> {
    /// Keeps `value`, in place of the one before.
    pub fn put(&self, value: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
    }

    /// The value, taken out.
    pub fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Calls `f` with the value, if there is one, and returns what it
    /// returns. Don't call the slot's other methods from `f`: the lock is
    /// held meanwhile.
    pub fn with<R>(&self, f: impl FnOnce(Option<&T>) -> R) -> R {
        f(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clones share the value: what the job's clone puts, the panel's reads.
    #[test]
    fn clones_share_the_value() {
        let panel = Slot::default();
        let job = panel.clone();
        assert_eq!(panel.with(|v| v.copied()), None);
        job.put(3);
        assert_eq!(panel.with(|v| v.copied()), Some(3));
        job.put(4);
        assert_eq!(panel.take(), Some(4));
        assert_eq!(job.take(), None);
    }
}
