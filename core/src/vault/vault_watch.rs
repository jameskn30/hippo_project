use std::{
    collections::BTreeSet,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use notify::RecommendedWatcher;
use rusqlite::Connection;

use crate::common::{
    database::{RefreshLockMode, canonical_database_path, lock_refresh},
    filesystem::{DirectoryIdentity, root_available},
};

use super::{
    note_repository::{self, Vault},
    transform_worker,
    vault_scanner::{self, ScanCounts},
    watch_events::WatchEvents,
};

const RETRY: Duration = Duration::from_secs(5);
const IDLE_WAKE: Duration = Duration::from_millis(250);

/// Tracks one monitored vault, its native watcher, and its next full scan.
struct WatchedVault {
    vault: Vault,
    /// Root identity verified by the last successful full scan in this run.
    known_root: Option<DirectoryIdentity>,
    events: WatchEvents,
    watcher: Option<RecommendedWatcher>,
    full_due: Instant,
}

impl WatchedVault {
    /// Attach a native directory watcher if the vault root is available.
    fn start_watcher(&mut self) {
        if self.watcher.is_some() || !root_available(&self.vault.root) {
            return;
        }
        match self.events.attach(&self.vault.root) {
            Ok(watcher) => self.watcher = Some(watcher),
            Err(error) => eprintln!(
                "Vault {} watcher unavailable; using scheduled scans: {error}",
                self.vault.id
            ),
        }
    }

    /// Return the earlier of the next batch and full-scan deadlines.
    fn deadline(&self) -> Instant {
        self.events
            .deadline()
            .map_or(self.full_due, |deadline| deadline.min(self.full_due))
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
        let batch = self.events.take_due(now, full_due);
        if !full_due && batch.is_none() {
            return Ok(false);
        }
        if !full_due
            && let Some(paths) = batch.as_ref().and_then(|batch| batch.paths.as_ref())
            && let Some(root) = self.known_root
            && let Some(counts) = vault_scanner::capture_paths(db, &self.vault, root, paths)?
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
                if !root_available(&self.vault.root) {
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
    let database = canonical_database_path(database)?;
    let _owner = lock_refresh(&database, RefreshLockMode::Watch)?;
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
            events: WatchEvents::new(wake.clone()),
            watcher: None,
            full_due: Instant::now(),
        });
    }
    let (index_wake, index_ready) = sync_channel(1);
    // Independent connections let capture commit newer revisions during parsing.
    let index_db = note_repository::open_database(&database)?;
    thread::scope(|scope| {
        let worker =
            scope.spawn(move || transform_worker::run_pending(index_db, &ids, stop, index_ready));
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
            let now = Instant::now();
            let wait = vaults
                .iter()
                .map(|vault| vault.deadline().saturating_duration_since(now))
                .fold(IDLE_WAKE, Duration::min);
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
