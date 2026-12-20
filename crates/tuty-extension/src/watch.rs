//! Coalesce filesystem notifications before asking a view to read disk.
use notify::{Event, EventKind, RecommendedWatcher, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use notify::RecursiveMode;

/// A notification invalidates the view's snapshot. Errors and dropped events
/// also invalidate it, since the watcher cannot identify the affected files.
pub struct Changes {
    _watcher: RecommendedWatcher,
    pending: Arc<AtomicBool>,
}

impl Changes {
    /// Create a watch off the UI thread. Callers reconcile after registration
    /// to cover edits made before the watch began.
    pub fn new(
        roots: &[(PathBuf, RecursiveMode)],
        relevant: impl Fn(&Path) -> bool + Send + 'static,
    ) -> notify::Result<Self> {
        let pending = Arc::new(AtomicBool::new(true));
        let signal = pending.clone();
        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            if result.is_err()
                || result.is_ok_and(|event| {
                    event.need_rescan()
                        || (!matches!(event.kind, EventKind::Access(_))
                            && (event.paths.is_empty()
                                || event.paths.iter().any(|path| relevant(path))))
                })
            {
                signal.store(true, Ordering::Relaxed);
            }
        })?;
        for (root, mode) in roots {
            watcher.watch(root, *mode)?;
        }
        Ok(Self {
            _watcher: watcher,
            pending,
        })
    }

    pub fn take_changed(&self) -> bool {
        self.pending.swap(false, Ordering::Relaxed)
    }
}
