use std::{
    collections::BTreeSet,
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{CreateKind, ModifyKind, RemoveKind},
};
use rusqlite::Connection;

use super::{
    note_repository::{self, Vault},
    parser::markdown_parser,
    source_loader::{self, DirectoryIdentity},
    transform_worker,
    vault_scanner::{self, ScanCounts},
};

const QUIET: Duration = Duration::from_millis(500);
const MAX_WAIT: Duration = Duration::from_secs(2);
const MAX_PATHS: usize = 256;
const INDEX_BATCH_SIZE: u16 = 16;
const RETRY: Duration = Duration::from_secs(5);
const IDLE_WAKE: Duration = Duration::from_millis(250);

/// Coordinate the exclusive watcher with shared manual command locks.
pub fn lock_refresh(database: &Path, exclusive: bool) -> Result<File> {
    let mut path = database.canonicalize()?.into_os_string();
    path.push(".watch.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("Open refresh lock {}", Path::new(&path).display()))?;
    let locked = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    locked.with_context(|| {
        if exclusive {
            "Another watcher, scan, index, or refresh is active for this database"
        } else {
            "Automatic refresh is active for this database; stop the watcher to run this command"
        }
    })?;
    Ok(file)
}

#[derive(Default)]
struct Inbox {
    batch: Option<Batch>,
}

struct Batch {
    first: Instant,
    last: Instant,
    paths: BTreeSet<PathBuf>,
    full: bool,
    rewatch: bool,
}

impl Batch {
    /// Flush after quiet time or when the maximum batch delay expires.
    fn deadline(&self) -> Instant {
        (self.first + MAX_WAIT).min(self.last + QUIET)
    }

    /// Replace the queued paths with a single full-scan request.
    fn request_full_scan(&mut self) {
        self.paths.clear();
        self.full = true;
    }
}

#[derive(Clone)]
struct EventSink {
    inbox: Arc<Mutex<Inbox>>,
    wake: SyncSender<()>,
}

impl EventSink {
    /// Coalesce a watcher hint into a bounded batch for this vault.
    fn push(&self, root: &Path, event: notify::Result<Event>) {
        let now = Instant::now();
        let mut inbox = self.inbox.lock().expect("watch inbox is poisoned");
        let batch = inbox.batch.get_or_insert_with(|| Batch {
            first: now,
            last: now,
            paths: BTreeSet::new(),
            full: false,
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
                        batch.request_full_scan();
                        continue;
                    };
                    if source_loader::excluded(relative) {
                        continue;
                    }
                    if source_loader::markdown(relative)
                        && source_loader::validate_relative(relative).is_ok()
                    {
                        batch.last = now;
                        if !batch.full {
                            batch.paths.insert(relative.to_owned());
                            // A full inventory recovers paths dropped during an event burst.
                            if batch.paths.len() > MAX_PATHS {
                                batch.request_full_scan();
                            }
                        }
                    } else if !known_file {
                        batch.last = now;
                        batch.request_full_scan();
                    }
                }
            }
            unreliable => {
                if let Err(error) = unreliable {
                    eprintln!("Watcher for {} reported {error}", root.display());
                    batch.rewatch = true;
                }
                batch.last = now;
                batch.request_full_scan();
            }
        }
        if !batch.full && batch.paths.is_empty() {
            inbox.batch = None;
        } else {
            let _ = self.wake.try_send(());
        }
    }
}

struct WatchedVault {
    vault: Vault,
    known_root: Option<DirectoryIdentity>,
    sink: EventSink,
    watcher: Option<RecommendedWatcher>,
    full_due: Instant,
}

impl WatchedVault {
    /// Attach a native directory watcher if the vault root is available.
    fn start_watcher(&mut self) {
        if self.watcher.is_some() || !source_loader::root_available(&self.vault.root) {
            return;
        }
        let root = self.vault.root.clone();
        let sink = self.sink.clone();
        let watcher = RecommendedWatcher::new(
            move |event: notify::Result<Event>| {
                // Access events include reads done by Hippo's own scanner.
                if !matches!(&event, Ok(event) if event.kind.is_access() && !event.need_rescan()) {
                    sink.push(&root, event);
                }
            },
            Config::default().with_follow_symlinks(false),
        )
        .and_then(|mut watcher| {
            watcher.watch(&self.vault.root, RecursiveMode::Recursive)?;
            Ok(watcher)
        });
        match watcher {
            Ok(watcher) => self.watcher = Some(watcher),
            Err(error) => eprintln!(
                "Vault {} watcher unavailable; using scheduled scans: {error}",
                self.vault.id
            ),
        }
    }

    /// Take eligible work and leave subsequent events in a fresh batch.
    fn take_batch(&self, now: Instant, full_due: bool) -> Option<Batch> {
        let mut inbox = self.sink.inbox.lock().expect("watch inbox is poisoned");
        if full_due
            || inbox
                .batch
                .as_ref()
                .is_some_and(|batch| now >= batch.deadline())
        {
            inbox.batch.take()
        } else {
            None
        }
    }

    /// Return the earlier of the next batch and full-scan deadlines.
    fn deadline(&self) -> Instant {
        let inbox = self.sink.inbox.lock().expect("watch inbox is poisoned");
        inbox
            .batch
            .as_ref()
            .map_or(self.full_due, |batch| self.full_due.min(batch.deadline()))
    }

    /// Capture due changes and report whether to wake the indexing worker.
    fn refresh_due(
        &mut self,
        db: &mut Connection,
        now: Instant,
        interval: Duration,
        poll: bool,
    ) -> Result<bool> {
        let full_due = now >= self.full_due;
        let batch = self.take_batch(now, full_due);
        if !full_due && batch.is_none() {
            return Ok(false);
        }
        if let Some(batch) = batch.as_ref().filter(|batch| !full_due && !batch.full)
            && let Some(root) = self.known_root
            && let Some(counts) = vault_scanner::capture_paths(db, &self.vault, root, &batch.paths)?
        {
            self.report("Changes", &counts);
            return Ok(counts.created + counts.updated > 0);
        }

        if batch.is_some_and(|batch| batch.rewatch) {
            self.watcher = None;
        }
        if !poll {
            self.start_watcher();
        }
        match vault_scanner::scan_watched(db, self.vault.id, &mut self.known_root)?.outcome {
            Ok(counts) => {
                self.full_due = Instant::now() + interval;
                self.report("Full scan", &counts);
                Ok(true)
            }
            Err(error) => {
                if !source_loader::root_available(&self.vault.root) {
                    self.watcher = None;
                }
                self.full_due = Instant::now() + RETRY.min(interval);
                eprintln!("Vault {} scan incomplete: {error}", self.vault.id);
                Ok(false)
            }
        }
    }

    /// Print the capture counts for one vault.
    fn report(&self, action: &str, counts: &ScanCounts) {
        println!(
            "Vault {} {action}: created {} | updated {} | unchanged {} | deleted {}",
            self.vault.id, counts.created, counts.updated, counts.unchanged, counts.deleted
        );
    }
}

/// Run automatic capture and the indexing worker until shutdown.
pub fn watch(
    db: &mut Connection,
    database: &Path,
    ids: &[i64],
    interval: Duration,
    poll: bool,
    stop: &AtomicBool,
) -> Result<()> {
    ensure!(!ids.is_empty(), "Select at least one registered vault");
    ensure!(!interval.is_zero(), "Rescan interval must be positive");
    let database = database.canonicalize()?;
    let _owner = lock_refresh(&database, true)?;
    let (wake, ready) = sync_channel(1);
    let mut vaults = Vec::new();
    let ids: Vec<_> = ids
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    for id in &ids {
        let vault = note_repository::get_vault(db, *id)?;
        ensure!(
            !database.starts_with(&vault.root),
            "The database must be outside watched vault {}",
            vault.id
        );
        vaults.push(WatchedVault {
            vault,
            known_root: None,
            sink: EventSink {
                inbox: Arc::new(Mutex::new(Inbox::default())),
                wake: wake.clone(),
            },
            watcher: None,
            full_due: Instant::now(),
        });
    }
    let (index_wake, index_ready) = sync_channel(1);
    // Independent connections let capture commit newer revisions during parsing.
    let index_db = note_repository::open_database(&database)?;
    thread::scope(|scope| {
        let worker = scope.spawn(move || index_pending(index_db, &ids, stop, index_ready));
        while !stop.load(Ordering::Relaxed) && !worker.is_finished() {
            for vault in &mut vaults {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                match vault.refresh_due(db, Instant::now(), interval, poll) {
                    Ok(true) => {
                        let _ = index_wake.try_send(());
                    }
                    Ok(false) => {}
                    Err(error) => {
                        vault.full_due = Instant::now() + RETRY.min(interval);
                        eprintln!("Vault {} refresh failed: {error:#}", vault.vault.id);
                    }
                }
            }
            let wait =
                vaults
                    .iter()
                    .map(WatchedVault::deadline)
                    .min()
                    .map_or(IDLE_WAKE, |deadline| {
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(IDLE_WAKE)
                    });
            let _ = ready.recv_timeout(wait);
        }
        stop.store(true, Ordering::Relaxed);
        let _ = index_wake.try_send(());
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("Indexing worker stopped unexpectedly"))?;
        Ok(())
    })
}

/// Drain pending notes in bounded batches across the selected vaults.
fn index_pending(mut db: Connection, ids: &[i64], stop: &AtomicBool, wake: Receiver<()>) {
    let parser = markdown_parser();
    while !stop.load(Ordering::Relaxed) {
        let mut more = false;
        for id in ids {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            match transform_worker::index_pending(&mut db, &parser, *id, INDEX_BATCH_SIZE, stop) {
                Ok((seen, counts)) => {
                    more |= seen == usize::from(INDEX_BATCH_SIZE);
                    if counts.indexed + counts.failed + counts.skipped > 0 {
                        println!(
                            "Vault {id} Index: indexed {} | skipped {} | failed {}",
                            counts.indexed, counts.skipped, counts.failed
                        );
                    }
                }
                Err(error) => eprintln!("Vault {id} indexing failed: {error:#}"),
            }
        }
        if !more {
            let _ = wake.recv_timeout(RETRY);
        }
    }
}
