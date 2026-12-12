use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc::SyncSender},
    time::{Duration, Instant},
};

use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{CreateKind, ModifyKind, RemoveKind},
};

use super::source_loader;

const QUIET: Duration = Duration::from_millis(500);
const MAX_WAIT: Duration = Duration::from_secs(2);
const MAX_PATHS: usize = 256;

/// Deduplicated paths and timing for a burst of watcher events.
pub(super) struct Batch {
    first: Instant,
    last: Instant,
    /// A full scan replaces the path set when coverage is uncertain.
    pub(super) paths: Option<BTreeSet<PathBuf>>,
    /// Recreate the native watcher after an error.
    pub(super) rewatch: bool,
}

impl Batch {
    /// Flush after quiet time or when the maximum batch delay expires.
    fn deadline(&self) -> Instant {
        (self.first + MAX_WAIT).min(self.last + QUIET)
    }
}

/// Collects native watcher hints and wakes the scan loop for one vault.
#[derive(Clone)]
pub(super) struct WatchEvents {
    batch: Arc<Mutex<Option<Batch>>>,
    wake: SyncSender<()>,
}

impl WatchEvents {
    /// Create an empty event inbox for a selected vault.
    pub(super) fn new(wake: SyncSender<()>) -> Self {
        Self {
            batch: Arc::new(Mutex::new(None)),
            wake,
        }
    }

    /// Attach a recursive native watcher to the vault root.
    pub(super) fn attach(&self, root: &Path) -> notify::Result<RecommendedWatcher> {
        let events = self.clone();
        let event_root = root.to_owned();
        let mut watcher = RecommendedWatcher::new(
            move |event| events.push(&event_root, event),
            Config::default().with_follow_symlinks(false),
        )?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(watcher)
    }

    /// Take eligible work and leave subsequent events in a fresh batch.
    pub(super) fn take_due(&self, now: Instant, full_due: bool) -> Option<Batch> {
        let mut pending = self.batch.lock().expect("watch inbox is poisoned");
        if full_due
            || pending
                .as_ref()
                .is_some_and(|batch| now >= batch.deadline())
        {
            pending.take()
        } else {
            None
        }
    }

    /// Return the deadline if this vault has queued events.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let pending = self.batch.lock().expect("watch inbox is poisoned");
        pending.as_ref().map(Batch::deadline)
    }

    /// Coalesce a watcher hint into a bounded path set or a full-scan request.
    fn push(&self, root: &Path, event: notify::Result<Event>) {
        // Access events include reads done by Hippo's own scanner.
        if matches!(&event, Ok(event) if event.kind.is_access() && !event.need_rescan()) {
            return;
        }
        let now = Instant::now();
        let mut pending = self.batch.lock().expect("watch inbox is poisoned");
        let batch = pending.get_or_insert_with(|| Batch {
            first: now,
            last: now,
            paths: Some(BTreeSet::new()),
            rewatch: false,
        });
        match event {
            Ok(event) if !event.need_rescan() => {
                let known_file = matches!(
                    event.kind,
                    EventKind::Create(CreateKind::File)
                        | EventKind::Remove(RemoveKind::File)
                        | EventKind::Modify(ModifyKind::Data(_))
                );
                for path in event.paths {
                    let Ok(relative) = path.strip_prefix(root) else {
                        batch.paths = None;
                        continue;
                    };
                    if source_loader::excluded(relative) {
                        continue;
                    }
                    if source_loader::markdown(relative)
                        && source_loader::validate_relative(relative).is_ok()
                    {
                        batch.last = now;
                        if let Some(paths) = &mut batch.paths {
                            paths.insert(relative.to_owned());
                            // A full inventory recovers paths dropped during an event burst.
                            if paths.len() > MAX_PATHS {
                                batch.paths = None;
                            }
                        }
                    } else if !known_file {
                        batch.last = now;
                        batch.paths = None;
                    }
                }
            }
            unreliable => {
                if let Err(error) = unreliable {
                    eprintln!("Watcher for {} reported {error}", root.display());
                    batch.rewatch = true;
                }
                batch.last = now;
                batch.paths = None;
            }
        }
        if batch.paths.as_ref().is_some_and(BTreeSet::is_empty) {
            *pending = None;
        } else {
            let _ = self.wake.try_send(());
        }
    }
}
