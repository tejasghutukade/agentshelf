//! End-to-end: link a folder of text and Markdown files, sync, then use every
//! retrieval tool against it.

mod common;

use agentshelf_core::ingest::SyncOutcome;
use agentshelf_core::read::{GrepRequest, MatchKind, ReadRequest, ReadTarget, VerifyRequest};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::TestEnv;

const GUIDE: &str = "# Operations Guide

Intro paragraph about the system.

## Startup errors

If the service fails with error code E-4021 during startup, the cache
directory is not writable. Fix the permissions and restart.

## Shutdown

The service drains connections for thirty seconds before exiting.
";

fn setup() -> (TestEnv, i64) {
    let env = TestEnv::new();
    let files = env.files();
    std::fs::write(files.join("guide.md"), GUIDE).unwrap();
    let log: String = (1..=300)
        .map(|i| {
            format!(
                "2026-12-01T10:{:02}:00Z INFO request {i} served in {}ms\n",
                i % 60,
                i * 3
            )
        })
        .collect();
    std::fs::write(
        files.join("server.txt"),
        format!("{log}2026-12-01T11:00:00Z ERROR upstream timeout after 30s\n"),
    )
    .unwrap();
    std::fs::write(files.join("ignored.csv"), "a,b\n1,2\n").unwrap();
    std::fs::create_dir_all(files.join(".hidden")).unwrap();
    std::fs::write(files.join(".hidden/secret.txt"), "should not be indexed").unwrap();

    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &files).unwrap();
    let report = env.engine.sync(c.id, &mut |_| {}).unwrap();
    assert_eq!(report.added, 2, "{report:?}");
    assert_eq!(report.failed, 0, "{report:?}");
    (env, c.id)
}

fn search(env: &TestEnv, query: &str, mode: SearchMode) -> agentshelf_core::search::SearchResponse {
    env.engine
        .search(&SearchRequest {
            query: query.into(),
            collection_id: None,
            document_id: None,
            mode,
            limit: 10,
        })
        .unwrap()
}

#[test]
fn indexes_supported_files_only_and_keeps_structure() {
    let (env, c) = setup();
    let docs = env.engine.documents(Some(c)).unwrap();
    assert_eq!(docs.len(), 2);
    let guide = docs.iter().find(|d| d.path.ends_with("guide.md")).unwrap();
    assert_eq!(guide.title.as_deref(), Some("Operations Guide"));
    assert_eq!(guide.status, "indexed");

    let outline = env.engine.outline(guide.id).unwrap();
    let titles: Vec<_> = outline.sections.iter().map(|s| (s.level, s.title.as_str())).collect();
    assert_eq!(
        titles,
        vec![(1, "Operations Guide"), (2, "Startup errors"), (2, "Shutdown")]
    );
    // The H2 sections nest under the H1.
    assert_eq!(outline.sections[1].parent_id, Some(outline.sections[0].id));

    // Reading a section returns exactly that slice of the file.
    let section = &outline.sections[1];
    let read = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Section { section_id: section.id },
            context_bytes: 0,
            max_bytes: 100_000,
        })
        .unwrap();
    assert!(read.text.starts_with("## Startup errors"));
    assert_eq!(&GUIDE[read.byte_start as usize..read.byte_end as usize], read.text);
}

#[test]
fn word_and_exact_search_with_references() {
    let (env, _) = setup();
    let words = search(&env, "cache directory permissions", SearchMode::Words);
    let top = &words.hits[0];
    assert!(top.path.ends_with("guide.md"));
    // The file name joins the title in the contextual header (it often carries
    // identifiers such as a fiscal year that the title lacks).
    assert_eq!(top.section, "Operations Guide (guide) › Startup errors");
    assert!(top.snippet.contains('«'));

    // The reference resolves to the exact chunk text from the file.
    let read = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Ref {
                reference: top.reference.clone(),
            },
            context_bytes: 0,
            max_bytes: 100_000,
        })
        .unwrap();
    assert_eq!(&GUIDE[top.byte_start as usize..top.byte_end as usize], read.text);

    // Exact search finds the code; auto mode fuses words + exact.
    let exact = search(&env, "4021", SearchMode::Exact);
    assert_eq!(exact.hits.len(), 1);
    let auto = search(&env, "what does E-4021 mean", SearchMode::Auto);
    assert!(auto.hits[0].matched_by.contains(&"exact"));
    assert!(auto.hits[0].path.ends_with("guide.md"));
}

#[test]
fn grep_returns_lines_with_context() {
    let (env, _) = setup();
    let res = env
        .engine
        .grep(&GrepRequest {
            pattern: r"ERROR \w+".into(),
            literal: false,
            ignore_case: false,
            collection_id: None,
            document_id: None,
            context_lines: 2,
            max_matches: 10,
        })
        .unwrap();
    assert_eq!(res.matches.len(), 1);
    let m = &res.matches[0];
    assert_eq!(m.line_number, 301);
    assert!(m.line.contains("upstream timeout"));
    assert_eq!(m.before.len(), 2);
    assert!(m.after.is_empty());
    // The ref points at the matched text itself.
    let read = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Ref {
                reference: m.reference.clone(),
            },
            context_bytes: 0,
            max_bytes: 1000,
        })
        .unwrap();
    assert_eq!(read.text, "ERROR upstream");

    let capped = env
        .engine
        .grep(&GrepRequest {
            pattern: "INFO".into(),
            literal: true,
            ignore_case: true,
            collection_id: None,
            document_id: None,
            context_lines: 1,
            max_matches: 5,
        })
        .unwrap();
    assert_eq!(capped.matches.len(), 5);
    assert!(capped.truncated);
    assert_eq!(capped.matches[4].after.len(), 1);
}

#[test]
fn verify_quote_exact_normalized_and_missing() {
    let (env, _) = setup();
    let verify = |q: &str| {
        env.engine
            .verify_quote(&VerifyRequest {
                quote: q.into(),
                collection_id: None,
                document_id: None,
                max_locations: 5,
            })
            .unwrap()
    };
    let exact = verify("the cache\ndirectory is not writable");
    assert_eq!(exact.match_kind, Some(MatchKind::Exact));
    // Re-flowed whitespace, as an agent would quote it.
    let normalized = verify("the cache directory is not writable");
    assert_eq!(normalized.match_kind, Some(MatchKind::Normalized));
    assert_eq!(normalized.locations[0].text, "the cache\ndirectory is not writable");
    let ci = verify("THE SERVICE DRAINS CONNECTIONS");
    assert_eq!(ci.match_kind, Some(MatchKind::CaseInsensitive));
    let missing = verify("the cache directory is read-only");
    assert!(!missing.found);
}

#[test]
fn resync_detects_unchanged_changed_and_missing() {
    let (env, c) = setup();
    let files = env.files();
    let report = env.engine.sync(c, &mut |_| {}).unwrap();
    assert_eq!((report.unchanged, report.added, report.updated), (2, 0, 0));

    std::fs::write(files.join("guide.md"), GUIDE.replace("thirty seconds", "sixty seconds")).unwrap();
    std::fs::remove_file(files.join("server.txt")).unwrap();
    let report = env.engine.sync(c, &mut |_| {}).unwrap();
    let outcome = |name: &str| report.items.iter().find(|i| i.path.ends_with(name)).unwrap().outcome;
    assert_eq!(outcome("guide.md"), SyncOutcome::Updated);
    assert_eq!(outcome("server.txt"), SyncOutcome::Missing);
    assert_eq!(search(&env, "sixty", SearchMode::Words).hits.len(), 1);
    assert!(search(&env, "thirty", SearchMode::Words).hits.is_empty());

    // Removing the source removes its documents and index entries.
    assert!(env.engine.remove_source(c, &files).unwrap());
    assert!(env.engine.documents(Some(c)).unwrap().is_empty());
    assert!(search(&env, "service", SearchMode::Words).hits.is_empty());
}

#[test]
fn read_truncates_and_continues() {
    let (env, c) = setup();
    let log = env
        .engine
        .documents(Some(c))
        .unwrap()
        .into_iter()
        .find(|d| d.path.ends_with("server.txt"))
        .unwrap();
    let first = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Bytes {
                document_id: log.id,
                start: 0,
                end: None,
            },
            context_bytes: 0,
            max_bytes: 1000,
        })
        .unwrap();
    assert!(first.truncated);
    assert!(first.text.ends_with('\n'), "cut at a line break");
    let next = first.next.clone().unwrap();
    let second = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Ref { reference: next },
            context_bytes: 0,
            max_bytes: 1000,
        })
        .unwrap();
    assert_eq!(second.byte_start, first.byte_end);
}

#[test]
fn citation_gives_the_section_path_and_no_pages_for_text() {
    let (env, c) = setup();
    let guide = env
        .engine
        .documents(Some(c))
        .unwrap()
        .into_iter()
        .find(|d| d.path.ends_with("guide.md"))
        .unwrap();
    let start = GUIDE.find("E-4021").unwrap() as u64;
    let cite = env.engine.citation(guide.id, start, start + 6).unwrap();
    assert_eq!(cite.section_path, vec!["Operations Guide", "Startup errors"]);
    assert!(cite.pages.is_empty() && cite.boxes.is_empty() && !cite.ocr);
    assert!(env.engine.pages(guide.id).unwrap().is_empty());
    let (file, kind) = env.engine.document_file(guide.id).unwrap();
    assert!(file.ends_with("guide.md"));
    assert_eq!(kind, "markdown");
    assert!(env.engine.document_file(9_999).is_err());
}

#[test]
fn collections_can_be_renamed_flagged_and_deleted() {
    let (env, c) = setup();
    let other = env.engine.create_collection("Contracts").unwrap();
    let summaries = env.engine.collection_summaries().unwrap();
    let default = summaries.iter().find(|s| s.id == c).unwrap();
    assert_eq!((default.documents, default.sources), (2, 1));
    let contracts = summaries.iter().find(|s| s.id == other.id).unwrap();
    assert_eq!((contracts.documents, contracts.pages, contracts.sources), (0, 0, 0));

    let renamed = env.engine.rename_collection(c, "Ops notes").unwrap();
    assert_eq!(renamed.name, "Ops notes");
    assert!(env.engine.rename_collection(c, "Contracts").is_err());
    assert!(env.engine.rename_collection(c, "  ").is_err());
    assert!(env.engine.set_cloud_allowed(c, true).unwrap().cloud_allowed);

    // Deleting removes the index and the links, not the files.
    assert!(env.engine.delete_collection(c).unwrap());
    assert!(env.engine.documents(Some(c)).unwrap().is_empty());
    assert!(
        search(&env, "cache directory permissions", SearchMode::Words)
            .hits
            .is_empty()
    );
    assert!(env.files().join("guide.md").is_file());
    assert!(!env.engine.delete_collection(c).unwrap());
    let names: Vec<_> = env.engine.collections().unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(names, vec!["Contracts"]);
}
