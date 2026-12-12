# Automatic vault scanning

`hippo vault watch` keeps saved Markdown searchable while the process runs.
Choose the registered vault IDs to monitor.

```sh
hippo vault watch 1 2
hippo vault watch 1 --poll --rescan-seconds 30
```

Run it from a worktree with a migrated database configured, or pass
`--database PATH` before `watch`. The process runs in the foreground and
handles Ctrl+C or SIGTERM. Stop it before running a manual scan, index, or
refresh against the same database. Search and note status are available while
the watcher is running.

## From save to search

1. **Listen.** [The watcher](../../core/src/vault/vault_watch.rs) registers each
   selected vault recursively with Rust's `notify` library. Events identify paths
   that may have changed. Hippo checks the files on disk before accepting a
   change. `--poll` uses scheduled full scans only.
2. **Batch.** Each vault keeps one entry per pending path. A batch becomes
   eligible after 500 ms of quiet or 2 seconds from its first event. A burst
   exceeding 256 paths, a lost-event signal, or an uncertain directory change
   requests a full scan.
3. **Capture.** [The scanner](../../core/src/vault/vault_scanner.rs) reads
   Markdown and compares its hash with the latest capture. SQLite stores each
   changed capture and marks its new revision pending. A missing or unstable
   path in an incremental batch falls back to a full scan. The full scan
   confirms absence before soft-deleting a note. A failed inventory preserves
   previous captures. Scans skip symlinks, non-Markdown files, and `.obsidian`
   and `.git` metadata.
4. **Index.** [One worker](../../core/src/vault/transform_worker.rs) reads up to
   16 pending notes per vault at a time. Parsing uses a captured revision and
   runs outside the write transaction. If a save advances a revision before an
   older result publishes, SQLite rejects the old result. The note row holds
   only the latest pending capture, so repeated saves replace its pending
   work. Pending rows survive a restart.

## Full scans and recovery

The watcher runs a full scan at startup and every five minutes by default.
`--rescan-seconds` sets the interval. Full scans catch changes made while the
watcher was stopped and repair missed events. If a vault becomes unavailable
or its root changes during a run, Hippo preserves its captures and reports the
scan error. If a previously populated vault appears empty at startup, verify
the directory before confirming the deletion with a manual scan.

## Quick check

Start the watcher on a disposable registered vault. Save a Markdown file in
another editor, then run `hippo vault search <vault-id> <query>` in a second
terminal. Repeat with rapid saves and check that search returns the final text.
Restart the watcher after editing a file while it was stopped to verify startup
reconciliation.
