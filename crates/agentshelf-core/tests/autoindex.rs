//! Linked folders re-index by themselves when files appear, change or go away.

use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use agentshelf_core::autoindex::{AutoIndexer, Hooks, Options, SyncSummary};
use agentshelf_core::{AppPaths, Engine};

struct Report(Mutex<Sender<SyncSummary>>);
impl Hooks for Report {
    fn done(&self, _engine: &Engine, summary: &SyncSummary) {
        let _ = self.0.lock().unwrap().send(summary.clone());
    }
}

#[test]
fn files_are_indexed_when_they_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let files = root.join("files");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("a.md"), "# Alpha\n\nThe first note.\n").unwrap();
    let paths = AppPaths::at(root.join("data"));
    {
        let engine = Engine::open(&paths).unwrap();
        let c = engine.ensure_collection("default").unwrap();
        engine.add_source(c.id, &files).unwrap();
    }

    let (tx, rx) = channel();
    let options = Options {
        debounce: Duration::from_millis(200),
        rescan_every: Duration::from_secs(3600),
    };
    let indexer = AutoIndexer::start(paths.clone(), options, Report(Mutex::new(tx)));
    let next = || rx.recv_timeout(Duration::from_secs(20)).expect("a sync");

    let first = next();
    assert_eq!(
        (first.added, first.changed_documents.len()),
        (1, 1),
        "catch-up sync on start"
    );
    std::thread::sleep(Duration::from_millis(300)); // let the watcher settle

    std::fs::write(files.join("b.md"), "# Beta\n\nA new note.\n").unwrap();
    let s = next();
    assert_eq!(s.added, 1, "{s:?}");

    std::fs::write(files.join("a.md"), "# Alpha\n\nThe first note, edited.\n").unwrap();
    let mut s = next();
    while s.updated == 0 {
        s = next(); // a write can arrive as more than one batch of events
    }
    assert_eq!(s.changed_documents.len(), 1, "{s:?}");

    std::fs::remove_file(files.join("b.md")).unwrap();
    let mut s = next();
    while s.missing == 0 {
        s = next();
    }

    // Explicit requests work too (e.g. the app's "Rescan").
    indexer.request_sync();
    let s = next();
    assert_eq!(s.added + s.updated, 0);

    let engine = Engine::open(&paths).unwrap();
    let docs = engine.documents(None).unwrap();
    let a = docs.iter().find(|d| d.path.ends_with("a.md")).unwrap();
    assert_eq!(a.status, "indexed");
}
