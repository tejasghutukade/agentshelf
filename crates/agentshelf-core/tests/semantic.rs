//! Hybrid search with a stand-in embedder: a query that shares no words with
//! the answer is still found by meaning, while exact codes still win by text.

mod common;

use agentshelf_core::Result;
use agentshelf_core::inference::{Embedder, Reranker};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::TestEnv;
use std::sync::Arc;

/// Maps words to concepts so synonyms land close together.
struct Concepts;

const CONCEPTS: &[&[&str]] = &[
    &["capex", "capital", "purchases", "expenditure", "spending", "property"],
    &["revenue", "sales", "turnover"],
    &["employees", "headcount", "staff", "workforce"],
    &["dividend", "payout"],
];

fn embed(text: &str) -> Vec<f32> {
    let lower = text.to_lowercase();
    let mut v: Vec<f32> = CONCEPTS
        .iter()
        .map(|words| words.iter().filter(|w| lower.contains(*w)).count() as f32)
        .collect();
    v.push(0.05); // never a zero vector
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    v.iter().map(|x| x / n).collect()
}

impl Embedder for Concepts {
    fn model_id(&self) -> &str {
        "concepts"
    }
    fn dim(&self) -> usize {
        CONCEPTS.len() + 1
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| embed(t)).collect())
    }
    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        Ok(embed(query))
    }
}

/// Prefers passages containing the word "workforce".
struct PicksWorkforce;
impl Reranker for PicksWorkforce {
    fn model_id(&self) -> &str {
        "picks-workforce"
    }
    fn rerank(&self, _query: &str, docs: &[String]) -> Result<Vec<f32>> {
        Ok(docs
            .iter()
            .map(|d| if d.contains("workforce") { 1.0 } else { 0.0 })
            .collect())
    }
}

fn library() -> TestEnv {
    let mut env = TestEnv::new();
    let files = env.files();
    std::fs::write(
        files.join("report.md"),
        "# Annual report\n\n## Cash flow\n\nPurchases of property, plant and equipment were 1,577 in the year, funded entirely from operating cash flow.\n\n## People\n\nThe workforce grew to 95,000 staff members across every region and business line where the company operates.\n\n## Errors\n\nStartup failed with code E-4021 on two machines; both were restored from the nightly backup image.\n",
    )
    .unwrap();
    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &files).unwrap();
    env.engine.sync(c.id, &mut |_| {}).unwrap();
    env.engine.set_models(Some(Arc::new(Concepts)), None, 10);
    env.engine.embed_pending(None, None, 4, &mut |_| {}, &|| false).unwrap();
    env
}

fn search(
    env: &TestEnv,
    q: &str,
    mode: SearchMode,
) -> agentshelf_core::Result<agentshelf_core::search::SearchResponse> {
    env.engine.search(&SearchRequest {
        query: q.into(),
        collection_id: None,
        document_id: None,
        mode,
        limit: 3,
    })
}

#[test]
fn finds_by_meaning_when_no_words_overlap() {
    let env = library();
    let q = "capex spending";
    assert!(
        search(&env, q, SearchMode::Words).unwrap().hits.is_empty(),
        "keywords share nothing with the answer"
    );
    let semantic = search(&env, q, SearchMode::Semantic).unwrap();
    assert!(
        semantic.hits[0].snippet.contains("Purchases of property"),
        "{:?}",
        semantic.hits[0].snippet
    );
    assert_eq!(semantic.hits[0].matched_by, vec!["semantic"]);
    let hybrid = search(&env, q, SearchMode::Auto).unwrap();
    assert!(hybrid.hits[0].snippet.contains("Purchases of property"));
    assert!(hybrid.hits[0].reference.starts_with("shelf://1/1"));
}

#[test]
fn rare_codes_reach_the_top_in_hybrid() {
    let env = library();
    let hits = search(&env, "why did E-4021 happen", SearchMode::Auto).unwrap().hits;
    // Meaning-based search alone can't find a code; its one exact match
    // takes rank 2 unless it already ranks higher.
    let code = hits
        .iter()
        .position(|h| h.snippet.contains("E-4021"))
        .expect("code found");
    assert!(code <= 1, "{hits:?}");
}

#[test]
fn semantic_mode_without_a_model_is_a_clear_error() {
    let mut env = library();
    env.engine.set_models(None, None, 10);
    let err = search(&env, "capex", SearchMode::Semantic).unwrap_err().to_string();
    assert!(err.contains("embedding model"), "{err}");
    // Auto quietly falls back to keywords.
    assert!(search(&env, "workforce", SearchMode::Auto).is_ok());
}

#[test]
fn reranker_reorders_candidates() {
    let mut env = library();
    env.engine
        .set_models(Some(Arc::new(Concepts)), Some(Arc::new(PicksWorkforce)), 10);
    let hits = search(&env, "staff capex spending", SearchMode::Auto).unwrap().hits;
    assert!(
        hits[0].snippet.contains("workforce"),
        "{:?}",
        hits.iter().map(|h| &h.snippet).collect::<Vec<_>>()
    );
    assert!(hits[0].matched_by.contains(&"rerank"));
}

#[test]
fn reindexing_a_document_drops_its_stale_vectors() {
    let env = library();
    let files = env.files();
    std::fs::write(files.join("report.md"), "# Annual report\n\nOnly dividends remain.\n").unwrap();
    env.engine.sync(1, &mut |_| {}).unwrap();
    let c = env.engine.database().connection();
    let orphans: i64 = c
        .query_row(
            "SELECT count(*) FROM vec_d5 WHERE rowid NOT IN (SELECT id FROM chunks)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0);
}

#[test]
fn embedding_progress_per_document() {
    let env = library();
    let per_doc = env.engine.embedding_stats_by_document("concepts").unwrap();
    assert_eq!(per_doc.len(), 1);
    assert!(per_doc[0].total_chunks > 0);
    assert_eq!(per_doc[0].embedded_chunks, per_doc[0].total_chunks);
    let other = env.engine.embedding_stats_by_document("another-model").unwrap();
    assert_eq!(other[0].embedded_chunks, 0);
}

#[test]
fn editing_one_section_keeps_the_other_vectors() {
    let env = library();
    let before = env.engine.embedding_stats_for("concepts").unwrap();
    assert!(before.total_chunks >= 3, "{before:?}");
    assert_eq!(before.embedded_chunks, before.total_chunks);
    // Same file, one section changed (mtime moves, so sync re-indexes it).
    let files = env.files();
    std::fs::write(
        files.join("report.md"),
        "# Annual report\n\n## Cash flow\n\nPurchases of property, plant and equipment were 1,577 in the year, funded entirely from operating cash flow.\n\n## People\n\nThe workforce shrank to 90,000 staff members after the reorganisation of the regional offices and the shared services centres.\n\n## Errors\n\nStartup failed with code E-4021 on two machines; both were restored from the nightly backup image.\n",
    )
    .unwrap();
    let report = env.engine.sync(1, &mut |_| {}).unwrap();
    assert_eq!(report.updated, 1, "{report:?}");
    let after = env.engine.embedding_stats_for("concepts").unwrap();
    assert_eq!(after.total_chunks, before.total_chunks);
    assert_eq!(
        after.embedded_chunks,
        after.total_chunks - 1,
        "only the edited section needs a new vector"
    );

    // The kept vectors are attached to the new chunk ids and still searchable.
    let hits = search(&env, "capex", SearchMode::Semantic).unwrap().hits;
    assert!(hits[0].snippet.contains("1,577"), "{:?}", hits[0]);
    let done = env.engine.embed_pending(None, None, 4, &mut |_| {}, &|| false).unwrap();
    assert_eq!(done.done, 1);
}

/// A cloud embedder: same vectors, but marked remote and counting queries.
struct Cloud(std::sync::atomic::AtomicUsize);
impl Embedder for Cloud {
    fn model_id(&self) -> &str {
        "cloud-concepts"
    }
    fn dim(&self) -> usize {
        CONCEPTS.len() + 1
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| embed(t)).collect())
    }
    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(embed(query))
    }
    fn is_remote(&self) -> bool {
        true
    }
}

#[test]
fn cloud_models_only_see_libraries_that_allow_them() {
    let mut env = TestEnv::new();
    let files = env.files();
    std::fs::create_dir_all(files.join("private")).unwrap();
    std::fs::create_dir_all(files.join("shared")).unwrap();
    std::fs::write(
        files.join("private/a.md"),
        "# Payroll\n\nHeadcount grew to 95,000 staff.\n",
    )
    .unwrap();
    std::fs::write(files.join("shared/b.md"), "# Sales\n\nRevenue and turnover rose.\n").unwrap();
    let private = env.engine.ensure_collection("private").unwrap();
    let shared = env.engine.ensure_collection("shared").unwrap();
    env.engine.add_source(private.id, &files.join("private")).unwrap();
    env.engine.add_source(shared.id, &files.join("shared")).unwrap();
    env.engine.sync(private.id, &mut |_| {}).unwrap();
    env.engine.sync(shared.id, &mut |_| {}).unwrap();
    env.engine.set_cloud_allowed(shared.id, true).unwrap();

    let cloud = Arc::new(Cloud(Default::default()));
    env.engine.set_models(Some(cloud.clone()), None, 10);
    env.engine.embed_pending(None, None, 4, &mut |_| {}, &|| false).unwrap();
    let per_doc = env.engine.embedding_stats_by_document("cloud-concepts").unwrap();
    let embedded: Vec<(i64, i64)> = per_doc.iter().map(|d| (d.document_id, d.embedded_chunks)).collect();
    let docs = env.engine.documents(None).unwrap();
    for d in docs {
        let n = embedded.iter().find(|(id, _)| *id == d.id).map_or(0, |e| e.1);
        assert_eq!(n > 0, d.collection_id == shared.id, "{}: {n} chunks sent", d.path);
    }

    // A search in the private library never sends the query out...
    let queries = || cloud.0.load(std::sync::atomic::Ordering::SeqCst);
    let req = |collection_id, mode| SearchRequest {
        query: "workforce".into(),
        collection_id: Some(collection_id),
        document_id: None,
        mode,
        limit: 3,
    };
    let hits = env.engine.search(&req(private.id, SearchMode::Auto)).unwrap().hits;
    assert!(hits.is_empty() || hits.iter().all(|h| !h.matched_by.contains(&"semantic")));
    assert_eq!(queries(), 0);
    assert!(env.engine.search(&req(private.id, SearchMode::Semantic)).is_err());
    assert_eq!(queries(), 0);
    // ...while the shared one uses it.
    env.engine.search(&req(shared.id, SearchMode::Auto)).unwrap();
    assert_eq!(queries(), 1);
}

#[test]
fn reindexing_a_document_with_repeated_text_keeps_its_vectors() {
    let env = library();
    let files = env.files();
    // The same section text twice: identical chunks share a saved vector.
    let section = "## Notice\n\nThis page is intentionally repeated boilerplate that appears in several places throughout the annual filing.\n\n";
    std::fs::write(files.join("boiler.md"), format!("# Filing\n\nAn opening paragraph that is long enough to stand as its own chunk, well before the repeated notices begin.\n\n{section}{section}")).unwrap();
    env.engine.sync(1, &mut |_| {}).unwrap();
    env.engine.embed_pending(None, None, 4, &mut |_| {}, &|| false).unwrap();
    let c = env.engine.database().connection();
    let dupes: i64 = c
        .query_row(
            "SELECT count(*) FROM (SELECT text FROM chunks GROUP BY text HAVING count(*) > 1)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(dupes, 1, "the two notices are identical chunks");
    std::fs::write(files.join("boiler.md"), format!("# Filing\n\nAn opening paragraph that is long enough to stand as its own chunk, well before the repeated notices begin.\n\n{section}{section}## New\n\nAn added section with enough words in it to be its own chunk here.\n")).unwrap();
    let report = env.engine.sync(1, &mut |_| {}).unwrap();
    assert_eq!((report.updated, report.failed), (1, 0), "{report:?}");
}
