//! The bytes the host holds for a plugin in what it builds a piece at a time
//! (`cloud-builder`, `mesh-builder`) and in the views the app drew for it
//! (`drawn-views`), counted against a limit: the store's
//! memory limit only covers the plugin's own memory.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::format::too_large;

/// The bytes the host holds in all of a plugin's builders and views together, up to a
/// limit.
pub(crate) struct Room {
    /// Shared with the builders, each of which gives its bytes back when it's
    /// dropped, wherever that is.
    used: Arc<AtomicUsize>,
    limit: usize,
}

impl Room {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            used: Arc::default(),
            limit,
        }
    }

    /// An empty share of it, for a builder.
    pub(crate) fn share(&self) -> Share {
        Share {
            mine: 0,
            used: Arc::clone(&self.used),
            limit: self.limit,
        }
    }

    #[cfg(test)]
    pub(crate) fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }
}

/// A builder's bytes of its plugin's [`Room`].
pub(crate) struct Share {
    mine: usize,
    used: Arc<AtomicUsize>,
    limit: usize,
}

impl Share {
    /// Counts `bytes` more, or says they'd be too many.
    pub(crate) fn take(&mut self, bytes: usize) -> Result<(), String> {
        // In one step: another share may be dropped meanwhile, on another
        // thread.
        let more = |used: usize| used.checked_add(bytes).filter(|&used| used <= self.limit);
        (self.used)
            .try_update(Ordering::Relaxed, Ordering::Relaxed, more)
            .map_err(|_| too_large(self.limit))?;
        self.mine += bytes;
        Ok(())
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.used.fetch_sub(self.mine, Ordering::Relaxed);
    }
}
