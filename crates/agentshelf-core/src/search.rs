//! Search over chunks: BM25 word search (FTS5 unicode61), exact substring
//! search (FTS5 trigram) and meaning-based search (sqlite-vec), combined in
//! auto mode (see [`Tuning`]) and optionally reranked by a cross-encoder.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use rusqlite::OptionalExtension;

use crate::error::{Error, Result};
use crate::inference::{Embedder, Reranker};
use crate::refs::Ref;
use crate::vectors;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    /// Meaning-based search when the library is embedded, with exact matches
    /// for rare identifiers and quoted phrases, then reranking where allowed.
    /// Otherwise word search plus exact matching.
    #[default]
    Auto,
    /// BM25 over words (any of the query words; more matches rank higher).
    Words,
    /// Exact substring (case-insensitive), e.g. error codes or part numbers.
    Exact,
    /// Meaning-based search over embeddings only (needs an embedding model).
    Semantic,
}

#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: String,
    pub collection_id: Option<i64>,
    pub document_id: Option<i64>,
    pub mode: SearchMode,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    #[serde(rename = "ref")]
    pub reference: String,
    pub document_id: i64,
    pub collection_id: i64,
    pub path: String,
    pub title: Option<String>,
    /// Contextual header: "Title › Section › Subsection".
    pub section: String,
    pub page_start: Option<u32>,
    pub page_end: Option<u32>,
    pub byte_start: u64,
    pub byte_end: u64,
    /// Excerpt with matches wrapped in « ».
    pub snippet: String,
    /// Relative within one response; higher is better.
    pub score: f64,
    #[serde(skip)]
    pub chunk_id: i64,
    pub matched_by: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResponse {
    pub query: String,
    pub mode: SearchMode,
    pub hits: Vec<SearchHit>,
    /// Anything that made this search weaker than usual, e.g. the reranker
    /// was unreachable and results are in first-stage order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

static PHRASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"]+)""#).expect("valid regex"));
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_]+").expect("valid regex"));

/// How auto (hybrid) search combines its candidate lists. The eval harness
/// can override these to try alternatives; defaults change only when a
/// change holds up across every evaluation set, not just one.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    /// Weight of meaning-based candidates in reciprocal rank fusion.
    pub semantic_weight: f64,
    /// Weight of BM25 word matches.
    pub words_weight: f64,
    /// Weight of exact matches for quoted phrases and ID-like tokens.
    pub exact_weight: f64,
    /// RRF constant: larger flattens the advantage of top ranks.
    pub rrf_k: f64,
    /// At most this many results per page (0: no limit), so the top results
    /// cover more of the evidence.
    pub max_per_page: usize,
    /// With meaning-based candidates: leave the words list out, and take an
    /// exact match only for a quoted phrase or identifier that singles out a
    /// few chunks (`exact_max_matches`), placed at rank `exact_slot`. Off:
    /// fuse words, exact and meaning-based lists by rank.
    pub keyword_gate: bool,
    /// With the gate: an exact literal counts only if it matches at most this
    /// many chunks. A term found all over (a fiscal year in a library of
    /// filings) singles nothing out.
    pub exact_max_matches: usize,
    /// With the gate: the rank (1-based) each counted literal's best match
    /// takes. Fusing by rank can't promise a unique identifier's one match a
    /// place near the top without also promoting noise.
    pub exact_slot: usize,
    /// Weight of the first-stage rank in the final order after reranking
    /// (0: the reranker alone decides). Both ranks are combined as
    /// reciprocal ranks, `1/(k+rerank_rank) + w/(k+first_rank)` with k = 10.
    pub rerank_blend: f64,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            semantic_weight: 2.0,
            words_weight: 1.0,
            exact_weight: 1.0,
            rrf_k: 60.0,
            max_per_page: 0,
            keyword_gate: true,
            exact_max_matches: 5,
            exact_slot: 2,
            rerank_blend: 0.0,
        }
    }
}

/// Models available to a search. Without an embedder, search is keyword-only.
#[derive(Clone, Copy, Default)]
pub struct Models<'a> {
    pub embedder: Option<&'a dyn Embedder>,
    pub reranker: Option<&'a dyn Reranker>,
    /// How many fused candidates the reranker scores.
    pub rerank_depth: usize,
    pub tuning: Tuning,
}

pub fn search(conn: &Connection, req: &SearchRequest, models: Models) -> Result<SearchResponse> {
    let limit = req.limit.clamp(1, 200);
    let pool = (limit * 3).max(30);
    let mut notes = Vec::new();
    let hits = match req.mode {
        SearchMode::Words => match words_query(&req.query) {
            Some(q) => run(conn, Index::Words, &q, req, limit)?,
            None => Vec::new(),
        },
        SearchMode::Exact => {
            let literal = exact_literals(&req.query, true).into_iter().next();
            match literal {
                Some(lit) => run(conn, Index::Trigram(&lit), &trigram_query(&lit), req, limit)?,
                None => Vec::new(),
            }
        }
        SearchMode::Semantic => match models.embedder {
            Some(e) if e.is_remote() && !cloud_allowed(conn, req)? => {
                return Err(Error::InvalidInput(
                    "search by meaning uses a cloud model, and this library doesn't allow cloud models".into(),
                ));
            }
            Some(e) => semantic(conn, e, req, limit)?,
            None => {
                return Err(Error::InvalidInput(
                    "semantic search needs an embedding model (run `agentshelf embed`)".into(),
                ));
            }
        },
        SearchMode::Auto => {
            let t = models.tuning;
            let mut lists = Vec::new();
            if let Some(e) = models.embedder
                && (!e.is_remote() || cloud_allowed(conn, req)?)
                && vectors::stats(conn, Some(e.model_id()))?.embedded_chunks > 0
            {
                // If the model is unreachable (e.g. offline with a cloud
                // model), keyword results still come back.
                match semantic(conn, e, req, pool) {
                    Ok(hits) => lists.push((t.semantic_weight, hits)),
                    Err(err) => tracing::warn!("search by meaning unavailable: {err}"),
                }
            }
            // With meaning-based candidates and the gate on (the default), the
            // keyword lists don't join the fusion: across the evaluation suite
            // they mostly pushed weaker passages up. What dense search can't
            // do is find an identifier, so a quoted phrase or identifier that
            // matches only a few chunks puts its best match at a fixed rank.
            // Without meaning-based candidates, words and exact matches fuse.
            let dense = !lists.is_empty();
            let gated = dense && t.keyword_gate;
            let mut slotted = Vec::new();
            if !gated
                && t.words_weight > 0.0
                && let Some(q) = words_query(&req.query)
            {
                lists.push((t.words_weight, run(conn, Index::Words, &q, req, pool)?));
            }
            if t.exact_weight > 0.0 {
                let cap = if gated { t.exact_max_matches + 1 } else { pool };
                for lit in exact_literals(&req.query, false) {
                    let hits = run(conn, Index::Trigram(&lit), &trigram_query(&lit), req, cap.max(1))?;
                    if !gated {
                        lists.push((t.exact_weight, hits));
                    } else if hits.len() <= t.exact_max_matches
                        && let Some(best) = hits.into_iter().next()
                    {
                        slotted.push(best);
                    }
                }
            }
            let depth = if models.reranker.is_some() {
                models.rerank_depth.max(limit)
            } else {
                limit
            };
            // Fuse the whole pool, then apply the per-page limit before
            // cutting to size.
            let mut fused = fuse(lists, usize::MAX, t.rrf_k);
            if t.max_per_page > 0 {
                let mut per_page: HashMap<(i64, Option<u32>), usize> = HashMap::new();
                fused.retain(|h| {
                    let n = per_page.entry((h.document_id, h.page_start)).or_default();
                    *n += 1;
                    *n <= t.max_per_page
                });
            }
            for (i, mut hit) in slotted.into_iter().enumerate() {
                let slot = (t.exact_slot.max(1) - 1 + i).min(fused.len());
                match fused.iter().position(|h| h.chunk_id == hit.chunk_id) {
                    Some(at) if at <= slot => {}
                    found => {
                        if let Some(at) = found {
                            let mut matched_by = fused.remove(at).matched_by;
                            matched_by.append(&mut hit.matched_by);
                            matched_by.dedup();
                            hit.matched_by = matched_by;
                        }
                        // Keep scores descending down the list.
                        if let Some(h) = fused.get(slot) {
                            hit.score = h.score;
                        }
                        fused.insert(slot, hit);
                    }
                }
            }
            fused.truncate(depth);
            if let Some(r) = models.reranker
                && (!r.is_remote() || cloud_allowed(conn, req)?)
            {
                // A reranker that fails (offline, out of credits, too slow)
                // costs ordering quality, never the search.
                if let Err(err) = rerank(conn, r, &req.query, &mut fused, t.rerank_blend) {
                    tracing::warn!("reranking skipped: {err}");
                    notes.push(format!("reranking skipped ({err}); results are in first-stage order"));
                }
            }
            fused.truncate(limit);
            fused
        }
    };
    Ok(SearchResponse {
        query: req.query.clone(),
        mode: req.mode,
        hits,
        notes,
    })
}

/// Meaning-based candidates: nearest chunks to the embedded query.
/// Whether the query may go to a cloud model: the searched library (or any
/// library, for a search across all of them) allows cloud models.
fn cloud_allowed(conn: &Connection, req: &SearchRequest) -> Result<bool> {
    let allowed: Option<bool> = conn
        .query_row(
            "SELECT max(c.cloud_allowed) FROM collections c
             WHERE (?1 IS NULL OR c.id = ?1)
               AND (?2 IS NULL OR c.id = (SELECT collection_id FROM documents WHERE id = ?2))",
            rusqlite::params![req.collection_id, req.document_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(allowed.unwrap_or(false))
}

fn semantic(conn: &Connection, embedder: &dyn Embedder, req: &SearchRequest, limit: usize) -> Result<Vec<SearchHit>> {
    let q = embedder.embed_query(&req.query)?;
    let nearest = vectors::knn(conn, embedder.dim(), &q, limit, req.collection_id, req.document_id)?;
    let mut hits = Vec::with_capacity(nearest.len());
    for (chunk_id, distance) in nearest {
        if let Some(mut hit) = hit_for_chunk(conn, chunk_id)? {
            hit.score = 1.0 - distance;
            hit.matched_by = vec!["semantic"];
            hits.push(hit);
        }
    }
    Ok(hits)
}

fn hit_for_chunk(conn: &Connection, chunk_id: i64) -> Result<Option<SearchHit>> {
    Ok(conn
        .prepare_cached(
            "SELECT c.document_id, d.collection_id, d.path, d.title, c.heading, c.page_start, c.page_end, c.byte_start, c.byte_end, c.text
             FROM chunks c JOIN documents d ON d.id = c.document_id WHERE c.id = ?1",
        )?
        .query_row([chunk_id], |r| {
            let (collection_id, document_id): (i64, i64) = (r.get(1)?, r.get(0)?);
            let page_start: Option<u32> = r.get(5)?;
            let (byte_start, byte_end): (i64, i64) = (r.get(7)?, r.get(8)?);
            let text: String = r.get(9)?;
            let end = crate::parse::floor_char_boundary(&text, 240);
            Ok(SearchHit {
                reference: Ref { collection_id, document_id, page: page_start, start: byte_start as u64, end: byte_end as u64 }.to_string(),
                document_id,
                collection_id,
                path: r.get(2)?,
                title: r.get(3)?,
                section: r.get(4)?,
                page_start,
                page_end: r.get(6)?,
                byte_start: byte_start as u64,
                byte_end: byte_end as u64,
                snippet: format!("{}{}", &text[..end], if end < text.len() { " …" } else { "" }),
                score: 0.0,
                matched_by: Vec::new(),
                chunk_id,
            })
        })
        .optional()?)
}

/// Reorder `hits` by cross-encoder relevance. The top-ranked passages come
/// from fusion; the reranker decides their final order.
fn rerank(conn: &Connection, reranker: &dyn Reranker, query: &str, hits: &mut [SearchHit], blend: f64) -> Result<()> {
    if hits.len() < 2 {
        return Ok(());
    }
    let mut docs = Vec::with_capacity(hits.len());
    for h in hits.iter() {
        let (heading, text): (String, String) =
            conn.query_row("SELECT heading, text FROM chunks WHERE id = ?1", [h.chunk_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        docs.push(vectors::embedding_text(&heading, &text));
    }
    let scores = reranker.rerank(query, &docs)?;
    if scores.len() != hits.len() {
        return Err(Error::Inference(format!(
            "reranker returned {} scores for {} passages",
            scores.len(),
            hits.len()
        )));
    }
    for (h, s) in hits.iter_mut().zip(scores) {
        h.score = f64::from(s);
        if !h.matched_by.contains(&"rerank") {
            h.matched_by.push("rerank");
        }
    }
    if blend > 0.0 {
        blend_ranks(hits, blend);
    } else {
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.reference.cmp(&b.reference)));
    }
    Ok(())
}

/// Order `hits` (given in first-stage order, scored by the reranker) by
/// `1/(k+rerank_rank) + blend/(k+first_rank)`.
fn blend_ranks(hits: &mut [SearchHit], blend: f64) {
    const K: f64 = 10.0;
    let mut by_score: Vec<usize> = (0..hits.len()).collect();
    by_score.sort_by(|&a, &b| hits[b].score.total_cmp(&hits[a].score).then(a.cmp(&b)));
    let mut combined = vec![0.0; hits.len()];
    for (rank, &i) in by_score.iter().enumerate() {
        combined[i] = 1.0 / (K + rank as f64 + 1.0) + blend / (K + i as f64 + 1.0);
    }
    let mut order: Vec<usize> = (0..hits.len()).collect();
    order.sort_by(|&a, &b| combined[b].total_cmp(&combined[a]).then(a.cmp(&b)));
    let sorted: Vec<SearchHit> = order.iter().map(|&i| hits[i].clone()).collect();
    // Scores stay the reranker's, for display; only the order changes.
    for (slot, h) in hits.iter_mut().zip(sorted) {
        *slot = h;
    }
}

#[derive(Clone, Copy)]
enum Index<'a> {
    Words,
    /// Exact search for this literal.
    Trigram(&'a str),
}

fn run(conn: &Connection, index: Index, fts_query: &str, req: &SearchRequest, limit: usize) -> Result<Vec<SearchHit>> {
    // FTS5 counts trigram snippets in trigrams (a few characters), so exact
    // hits get a snippet built here, around the literal, from the chunk text.
    let (table, snippet, rank, label) = match index {
        Index::Words => (
            "chunks_fts",
            "snippet(chunks_fts, 1, '«', '»', ' … ', 24)",
            "bm25(chunks_fts, 1.5, 1.0)",
            "words",
        ),
        Index::Trigram(_) => ("chunks_trigram", "c.text", "bm25(chunks_trigram)", "exact"),
    };
    let literal = match index {
        Index::Trigram(lit) => Some(lit),
        Index::Words => None,
    };
    let sql = format!(
        "SELECT c.document_id, d.collection_id, d.path, d.title, c.heading, c.page_start, c.page_end, c.byte_start, c.byte_end,
                {snippet}, {rank} AS rank, c.id
         FROM {table} JOIN chunks c ON c.id = {table}.rowid JOIN documents d ON d.id = c.document_id
         WHERE {table} MATCH ?1 AND (?2 IS NULL OR d.collection_id = ?2) AND (?3 IS NULL OR c.document_id = ?3)
         ORDER BY rank LIMIT ?4"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(
        params![fts_query, req.collection_id, req.document_id, limit as i64],
        |r| {
            let collection_id: i64 = r.get(1)?;
            let document_id: i64 = r.get(0)?;
            let page_start: Option<u32> = r.get(5)?;
            let byte_start: i64 = r.get(7)?;
            let byte_end: i64 = r.get(8)?;
            let rank: f64 = r.get(10)?;
            Ok(SearchHit {
                reference: Ref {
                    collection_id,
                    document_id,
                    page: page_start,
                    start: byte_start as u64,
                    end: byte_end as u64,
                }
                .to_string(),
                document_id,
                collection_id,
                path: r.get(2)?,
                title: r.get(3)?,
                section: r.get(4)?,
                page_start,
                page_end: r.get(6)?,
                byte_start: byte_start as u64,
                byte_end: byte_end as u64,
                snippet: match literal {
                    Some(lit) => snippet_around(&r.get::<_, String>(9)?, lit),
                    None => r.get(9)?,
                },
                score: -rank,
                matched_by: vec![label],
                chunk_id: r.get(11)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Reciprocal Rank Fusion (k = 60) over several ranked lists.
fn fuse(lists: Vec<(f64, Vec<SearchHit>)>, limit: usize, k: f64) -> Vec<SearchHit> {
    let mut merged: HashMap<String, SearchHit> = HashMap::new();
    for (weight, list) in lists {
        for (rank, hit) in list.into_iter().enumerate() {
            let rrf = weight / (k + rank as f64 + 1.0);
            merged
                .entry(hit.reference.clone())
                .and_modify(|h| {
                    h.score += rrf;
                    for m in &hit.matched_by {
                        if !h.matched_by.contains(m) {
                            h.matched_by.push(m);
                        }
                    }
                    // Exact snippets show the matched code; prefer them.
                    if hit.matched_by.contains(&"exact") {
                        h.snippet = hit.snippet.clone();
                    }
                })
                .or_insert(SearchHit { score: rrf, ..hit });
        }
    }
    let mut hits: Vec<SearchHit> = merged.into_values().collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.reference.cmp(&b.reference)));
    hits.truncate(limit);
    hits
}

/// FTS5 query for word search: quoted phrases stay phrases; other words are
/// OR-ed, so documents matching more of them rank higher.
pub(crate) fn words_query(query: &str) -> Option<String> {
    let mut parts = Vec::new();
    for cap in PHRASE.captures_iter(query) {
        let words: Vec<&str> = WORD.find_iter(&cap[1]).map(|m| m.as_str()).collect();
        if !words.is_empty() {
            parts.push(format!("\"{}\"", words.join(" ")));
        }
    }
    let rest = PHRASE.replace_all(query, " ");
    for m in WORD.find_iter(&rest).take(32) {
        parts.push(format!("\"{}\"", m.as_str()));
    }
    parts.dedup();
    (!parts.is_empty()).then(|| parts.join(" OR "))
}

/// An identifier-like token: letters mixed with digits (`E-4021`, `0x1F`,
/// `v2.3.1`, `CVE-2015-5011`), `snake_case`, or a dotted name of three or
/// more parts (`com.ibm.mq`, `8.5.5.9`). Plain numbers, years, amounts and
/// section numbers (`4.2`, `$1,500`, `2019`) are not identifiers.
fn id_like(t: &str) -> bool {
    let n = t.chars().count();
    if !(3..=64).contains(&n) {
        return false;
    }
    let has_digit = t.chars().any(|c| c.is_ascii_digit());
    let has_alpha = t.chars().any(char::is_alphabetic);
    let parts: Vec<&str> = t.split('.').collect();
    let dotted = parts.len() >= 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(char::is_alphanumeric));
    let dotted = dotted && (has_alpha || parts.len() >= 4);
    (has_digit && has_alpha) || (has_alpha && t.contains('_')) || dotted
}

/// Literal strings to match exactly. In auto mode: quoted phrases and
/// identifier-like tokens (see `id_like`). When `whole_query` is set and
/// there are no quotes, the whole query is the literal.
pub(crate) fn exact_literals(query: &str, whole_query: bool) -> Vec<String> {
    let mut out: Vec<String> = PHRASE.captures_iter(query).map(|c| c[1].trim().to_string()).collect();
    if out.is_empty() && whole_query {
        out.push(query.trim().to_string());
    } else if !whole_query {
        let rest = PHRASE.replace_all(query, " ");
        for token in rest.split_whitespace() {
            let t = token.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '\'' | '!' | '?'));
            let t = t.trim_end_matches(['.', ':']);
            if id_like(t) {
                out.push(t.to_string());
            }
        }
    }
    out.retain(|s| s.chars().count() >= 3);
    out.dedup();
    out
}

/// About 200 characters around the first case-insensitive occurrence of
/// `literal`, with the match wrapped in « ».
fn snippet_around(text: &str, literal: &str) -> String {
    use crate::parse::floor_char_boundary;
    let found = regex::RegexBuilder::new(&regex::escape(literal))
        .case_insensitive(true)
        .build()
        .ok()
        .and_then(|re| re.find(text).map(|m| (m.start(), m.end())));
    let Some((ms, me)) = found else {
        let end = floor_char_boundary(text, 200);
        return format!("{}{}", &text[..end], if end < text.len() { " …" } else { "" });
    };
    let start = floor_char_boundary(text, ms.saturating_sub(80));
    let end = floor_char_boundary(text, me + 120);
    format!(
        "{}{}«{}»{}{}",
        if start > 0 { "… " } else { "" },
        &text[start..ms],
        &text[ms..me],
        &text[me..end],
        if end < text.len() { " …" } else { "" }
    )
}

fn trigram_query(literal: &str) -> String {
    format!("\"{}\"", literal.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_word_queries() {
        assert_eq!(
            words_query("force majeure clause").unwrap(),
            r#""force" OR "majeure" OR "clause""#
        );
        assert_eq!(
            words_query(r#""force majeure" notice"#).unwrap(),
            r#""force majeure" OR "notice""#
        );
        assert_eq!(words_query("  ?? "), None);
        assert_eq!(
            words_query(r#"say "hi" AND OR NOT"#).unwrap(),
            r#""hi" OR "say" OR "AND" OR "OR" OR "NOT""#
        );
    }

    #[test]
    fn exact_snippets_center_on_the_literal() {
        let text = format!("{} error code E-4021 occurred {}", "x".repeat(300), "y".repeat(300));
        let s = snippet_around(&text, "e-4021");
        assert!(s.contains("«E-4021»") && s.starts_with("… ") && s.ends_with(" …"));
        assert!(s.len() < 260);
    }

    #[test]
    fn blending_keeps_a_strong_first_stage_hit_near_the_top() {
        let hit = |r: &str, score: f64| SearchHit {
            reference: r.into(),
            document_id: 1,
            collection_id: 1,
            path: String::new(),
            title: None,
            section: String::new(),
            page_start: None,
            page_end: None,
            byte_start: 0,
            byte_end: 0,
            snippet: String::new(),
            score,
            chunk_id: 0,
            matched_by: Vec::new(),
        };
        // First-stage order a, b, c; the reranker prefers c, then b, then a.
        let mut hits = vec![hit("a", 0.1), hit("b", 0.5), hit("c", 0.9)];
        blend_ranks(&mut hits, 2.0);
        let order: Vec<&str> = hits.iter().map(|h| h.reference.as_str()).collect();
        // a: 1/13 + 2/11; b: 1/12 + 2/12; c: 1/11 + 2/13.
        assert_eq!(order, ["a", "b", "c"]);
        let mut hits = vec![hit("a", 0.1), hit("b", 0.5), hit("c", 0.9)];
        blend_ranks(&mut hits, 0.5);
        assert_eq!(hits[0].reference, "c");
        assert_eq!(hits[0].score, 0.9);
    }

    #[test]
    fn finds_exact_literals() {
        assert_eq!(
            exact_literals("why does E-4021 happen at startup?", false),
            vec!["E-4021"]
        );
        assert_eq!(
            exact_literals(r#"the "Supplier shall" term"#, false),
            vec!["Supplier shall"]
        );
        assert!(exact_literals("plain words only", false).is_empty());
        assert_eq!(
            exact_literals("CVE-2015-5011 in com.ibm.mq and log_level on 8.5.5.9", false),
            vec!["CVE-2015-5011", "com.ibm.mq", "log_level", "8.5.5.9"]
        );
        // Numbers, amounts, years and section numbers are not identifiers.
        assert!(exact_literals("section 4.2.1 of the 2019 report: $1,500.00 or 12.5%", false).is_empty());
        assert!(exact_literals("revenue in 2019", false).is_empty());
        assert_eq!(exact_literals("0x1F2A", true), vec!["0x1F2A"]);
        assert!(exact_literals("ab", true).is_empty());
    }
}
