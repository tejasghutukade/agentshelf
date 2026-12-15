//! Automatic indexing: linked files are watched and re-indexed when they
//! change, appear or disappear.
//!
//! An [`AutoIndexer`] runs one background thread with its own database
//! connection. It syncs on start (catching up on changes made while nothing
//! was running), after file-system changes settle, when asked to, and on a
//! timer as a safety net for file systems that drop change events (network
//! shares, some cloud folders). Re-reading the sources before each sync keeps
//! the watch list current when folders are linked or unlinked.
//!
//! Several processes may run one (the app and each MCP server). Syncs are
//! serialized by [`Engine::sync`]'s lock, and a second sync right after the
//! first finds nothing to do (unchanged files are skipped by size and mtime).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use notify_debouncer_mini::notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};
use serde::Serialize;

use crate::engine::Engine;
use crate::ingest::{SourceInfo, SyncItem, SyncOutcome};
use crate::parse::DocKind;
use crate::paths::AppPaths;

#[derive(Debug, Clone)]
pub struct Options {
    /// How long the file system must be quiet before a sync starts.
    pub debounce: Duration,
    /// Full re-scan interval, in case change events were missed.
    pub rescan_every: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(1500),
            rescan_every: Duration::from_secs(10 * 60),
        }
    }
}

/// The outcome of one sync over every collection.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncSummary {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub missing: usize,
    pub failed: usize,
    pub error: Option<String>,
    /// Documents added or re-indexed (e.g. to embed their new chunks).
    pub changed_documents: Vec<i64>,
}

/// Callbacks, run on the indexer's thread.
pub trait Hooks: Send + 'static {
    /// Once, after the indexer opens its engine (e.g. to attach models).
    fn opened(&self, _engine: &mut Engine) {}
    /// A sync is starting.
    fn started(&self) {}
    /// Each file a sync looked at.
    fn item(&self, _item: &SyncItem) {}
    /// After each sync (e.g. to embed the changed documents).
    fn done(&self, _engine: &Engine, _summary: &SyncSummary) {}
}

enum Msg {
    Sync,
    Stop,
}

/// Handle to the background indexer; stops it when dropped.
pub struct AutoIndexer {
    tx: Sender<Msg>,
    syncing: Arc<AtomicBool>,
}

impl AutoIndexer {
    pub fn start(paths: AppPaths, options: Options, hooks: impl Hooks) -> Self {
        let (tx, rx) = channel();
        let syncing = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            paths,
            options,
            hooks,
            tx: tx.clone(),
            syncing: syncing.clone(),
            watched: None,
        };
        std::thread::Builder::new()
            .name("agentshelf-autoindex".into())
            .spawn(move || worker.run(rx))
            .expect("spawn the indexer thread");
        Self { tx, syncing }
    }

    /// Sync soon (coalesced with other requests).
    pub fn request_sync(&self) {
        let _ = self.tx.send(Msg::Sync);
    }

    pub fn is_syncing(&self) -> bool {
        self.syncing.load(Ordering::SeqCst)
    }
}

impl Drop for AutoIndexer {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
    }
}

type Watcher = Debouncer<RecommendedWatcher>;

struct Worker<H: Hooks> {
    paths: AppPaths,
    options: Options,
    hooks: H,
    tx: Sender<Msg>,
    syncing: Arc<AtomicBool>,
    watched: Option<(Vec<(String, String)>, Watcher)>,
}

impl<H: Hooks> Worker<H> {
    fn run(mut self, rx: Receiver<Msg>) {
        let mut engine = match Engine::open(&self.paths) {
            Ok(e) => e,
            Err(e) => {
                tracing::error!("auto-indexing unavailable: {e}");
                return;
            }
        };
        self.hooks.opened(&mut engine);
        let mut due = true; // catch up on start
        loop {
            if due {
                // Requests that arrived before this sync are served by it.
                loop {
                    match rx.try_recv() {
                        Ok(Msg::Sync) => {}
                        Ok(Msg::Stop) => return,
                        Err(_) => break,
                    }
                }
                self.sync_all(&engine);
            }
            due = match rx.recv_timeout(self.options.rescan_every) {
                Ok(Msg::Sync) | Err(RecvTimeoutError::Timeout) => true,
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            };
        }
    }

    fn sync_all(&mut self, engine: &Engine) {
        self.syncing.store(true, Ordering::SeqCst);
        self.hooks.started();
        let mut summary = SyncSummary::default();
        let result = (|| -> crate::Result<()> {
            let mut sources = Vec::new();
            for c in engine.collections()? {
                sources.extend(engine.sources(c.id)?);
            }
            self.rewatch(&sources);
            let mut changed_paths = Vec::new();
            for c in engine.collections()? {
                let report = engine.sync(c.id, &mut |item| {
                    if matches!(item.outcome, SyncOutcome::Added | SyncOutcome::Updated) {
                        changed_paths.push((c.id, item.path.clone()));
                    }
                    self.hooks.item(item);
                })?;
                summary.added += report.added;
                summary.updated += report.updated;
                summary.unchanged += report.unchanged;
                summary.missing += report.missing;
                summary.failed += report.failed;
            }
            if !changed_paths.is_empty() {
                let docs = engine.documents(None)?;
                summary.changed_documents = docs
                    .iter()
                    .filter(|d| changed_paths.iter().any(|(c, p)| *c == d.collection_id && *p == d.path))
                    .map(|d| d.id)
                    .collect();
            }
            Ok(())
        })();
        if let Err(e) = result {
            tracing::warn!("sync failed: {e}");
            summary.error = Some(e.to_string());
        }
        self.syncing.store(false, Ordering::SeqCst);
        self.hooks.done(engine, &summary);
    }

    /// Watch the current sources, replacing the watcher if they changed.
    fn rewatch(&mut self, sources: &[SourceInfo]) {
        let mut key: Vec<(String, String)> = sources.iter().map(|s| (s.path.clone(), s.kind.clone())).collect();
        key.sort();
        key.dedup();
        if self.watched.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let tx = self.tx.clone();
        match watch(sources, self.options.debounce, move || {
            let _ = tx.send(Msg::Sync);
        }) {
            Ok(w) => self.watched = Some((key, w)),
            Err(e) => {
                tracing::warn!("folder watching unavailable: {e}");
                self.watched = None;
            }
        }
    }
}

/// What is being watched, for filtering events.
#[derive(Debug, Default, Clone)]
pub struct Scope {
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

impl Scope {
    pub fn from_sources(sources: &[SourceInfo]) -> Self {
        let mut scope = Scope::default();
        for s in sources {
            let p = PathBuf::from(&s.path);
            if s.kind == "folder" {
                scope.folders.push(p);
            } else {
                scope.files.push(p);
            }
        }
        scope
    }

    /// Whether a change at `path` can affect the index: a supported file in a
    /// linked folder (not hidden, as sync skips those), a linked file, or a
    /// folder inside a linked folder (it may have been moved or removed).
    pub fn is_relevant(&self, path: &Path) -> bool {
        if self.files.iter().any(|f| f == path) {
            return true;
        }
        let Some(root) = self.folders.iter().find(|f| path.starts_with(f)) else {
            return false;
        };
        let hidden = path
            .strip_prefix(root)
            .map(|rel| {
                rel.components()
                    .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
            })
            .unwrap_or(false);
        if hidden {
            return false;
        }
        DocKind::from_path(path).is_some() || path.extension().is_none()
    }

    /// Paths to register with the OS watcher: folders recursively, the
    /// parents of linked files non-recursively.
    fn targets(&self) -> Vec<(PathBuf, RecursiveMode)> {
        let mut out: Vec<(PathBuf, RecursiveMode)> = self
            .folders
            .iter()
            .map(|f| (f.clone(), RecursiveMode::Recursive))
            .collect();
        let parents: BTreeSet<PathBuf> = self
            .files
            .iter()
            .filter_map(|f| f.parent().map(Path::to_path_buf))
            // Already covered by a recursive watch.
            .filter(|p| !self.folders.iter().any(|f| p.starts_with(f)))
            .collect();
        out.extend(parents.into_iter().map(|p| (p, RecursiveMode::NonRecursive)));
        out
    }
}

/// Watch `sources`; `on_change` runs (on the watcher's thread) after relevant
/// changes settle. Paths that can't be watched (e.g. gone) are skipped.
pub fn watch(
    sources: &[SourceInfo],
    debounce: Duration,
    on_change: impl Fn() + Send + 'static,
) -> Result<Debouncer<RecommendedWatcher>, String> {
    let scope = Scope::from_sources(sources);
    let filter = scope.clone();
    let mut debouncer = new_debouncer(debounce, move |result: DebounceEventResult| match result {
        Ok(DebouncedEventBatch::Events(events)) => {
            if events.iter().any(|e| filter.is_relevant(&e.path)) {
                on_change();
            }
        }
        // Events were lost: the safe answer is a full re-scan.
        Ok(_) => on_change(),
        Err(e) => tracing::warn!("folder watcher error: {e}"),
    })
    .map_err(|e| e.to_string())?;
    for (path, mode) in scope.targets() {
        if let Err(e) = debouncer.watcher().watch(&path, mode) {
            tracing::warn!(path = %path.display(), "cannot watch: {e}");
        }
    }
    Ok(debouncer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: &str, kind: &str) -> SourceInfo {
        SourceInfo {
            id: 1,
            collection_id: 1,
            path: path.into(),
            kind: kind.into(),
        }
    }

    #[test]
    fn filters_events_to_what_sync_indexes() {
        let scope = Scope::from_sources(&[source("/lib/reports", "folder"), source("/inbox/contract.pdf", "file")]);
        assert!(scope.is_relevant(Path::new("/lib/reports/2023/10-K.pdf")));
        assert!(scope.is_relevant(Path::new("/lib/reports/notes.md")));
        assert!(
            scope.is_relevant(Path::new("/lib/reports/2024")),
            "a folder may have moved"
        );
        assert!(!scope.is_relevant(Path::new("/lib/reports/data.csv")));
        assert!(!scope.is_relevant(Path::new("/lib/reports/.cache/x.pdf")));
        assert!(!scope.is_relevant(Path::new("/lib/reportsX/a.pdf")));
        assert!(scope.is_relevant(Path::new("/inbox/contract.pdf")));
        assert!(
            !scope.is_relevant(Path::new("/inbox/other.pdf")),
            "only the linked file"
        );
    }

    #[test]
    fn linked_files_are_watched_through_their_parent() {
        let scope = Scope::from_sources(&[
            source("/lib", "folder"),
            source("/lib/sub/a.pdf", "file"),
            source("/inbox/a.pdf", "file"),
            source("/inbox/b.md", "file"),
        ]);
        let targets: Vec<_> = scope
            .targets()
            .into_iter()
            .map(|(p, m)| (p, m == RecursiveMode::Recursive))
            .collect();
        assert_eq!(
            targets,
            vec![(PathBuf::from("/lib"), true), (PathBuf::from("/inbox"), false)]
        );
    }
}
