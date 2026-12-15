//! Vector storage (sqlite-vec) and the embedding job.
//!
//! Vectors live in `vec_d<dim>` virtual tables (cosine distance, rowid =
//! chunk id). `chunk_embeddings` records which chunks are embedded and by which
//! model, so the job is resumable and a model change re-embeds only what's
//! stale.

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::inference::Embedder;

pub fn table_name(dim: usize) -> String {
    format!("vec_d{dim}")
}

pub fn ensure_table(conn: &Connection, dim: usize) -> Result<()> {
    if dim == 0 || dim > 8192 {
        return Err(Error::InvalidInput(format!("unsupported embedding dimension {dim}")));
    }
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS {} USING vec0(embedding float[{dim}] distance_metric=cosine)",
        table_name(dim)
    ))?;
    Ok(())
}

/// Names of all vector tables that exist.
pub(crate) fn vector_tables(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name GLOB 'vec_d[0-9]*' AND name NOT GLOB '*_*_*'",
    )?;
    let names = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // vec0 creates shadow tables (vec_d384_chunks, ...); keep only the main one.
    Ok(names
        .into_iter()
        .filter(|n| n[5..].chars().all(|c| c.is_ascii_digit()))
        .collect())
}

/// Remove a document's vectors (call before deleting its chunks).
pub fn clear_document(conn: &Connection, document_id: i64) -> Result<()> {
    for table in vector_tables(conn)? {
        conn.execute(
            &format!("DELETE FROM {table} WHERE rowid IN (SELECT id FROM chunks WHERE document_id = ?1)"),
            [document_id],
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct EmbeddingStats {
    pub model: Option<String>,
    pub total_chunks: i64,
    pub embedded_chunks: i64,
}

pub fn stats(conn: &Connection, model: Option<&str>) -> Result<EmbeddingStats> {
    let total_chunks: i64 = conn.query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))?;
    let embedded_chunks: i64 = match model {
        Some(m) => conn.query_row("SELECT count(*) FROM chunk_embeddings WHERE model = ?1", [m], |r| {
            r.get(0)
        })?,
        None => 0,
    };
    Ok(EmbeddingStats {
        model: model.map(str::to_string),
        total_chunks,
        embedded_chunks,
    })
}

/// Embedding progress of one document for a model.
#[derive(Debug, Clone, Serialize)]
pub struct DocumentEmbeddingStats {
    pub document_id: i64,
    pub total_chunks: i64,
    pub embedded_chunks: i64,
}

/// Per-document embedding progress for `model`, for progress displays.
pub fn stats_by_document(conn: &Connection, model: &str) -> Result<Vec<DocumentEmbeddingStats>> {
    let mut stmt = conn.prepare(
        "SELECT c.document_id, count(*), count(e.chunk_id)
         FROM chunks c LEFT JOIN chunk_embeddings e ON e.chunk_id = c.id AND e.model = ?1
         GROUP BY c.document_id ORDER BY c.document_id",
    )?;
    let rows = stmt.query_map([model], |r| {
        Ok(DocumentEmbeddingStats {
            document_id: r.get(0)?,
            total_chunks: r.get(1)?,
            embedded_chunks: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The text embedded for a chunk: contextual header + text.
pub fn embedding_text(heading: &str, text: &str) -> String {
    if heading.is_empty() {
        text.to_string()
    } else {
        format!("{heading}\n{text}")
    }
}

struct Pending {
    id: i64,
    text: String,
}

fn pending(
    conn: &Connection,
    model: &str,
    collection_id: Option<i64>,
    document_id: Option<i64>,
    cloud_only: bool,
    limit: usize,
) -> Result<Vec<Pending>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.id, c.heading, c.text FROM chunks c JOIN documents d ON d.id = c.document_id
         WHERE d.status = 'indexed' AND (?2 IS NULL OR d.collection_id = ?2) AND (?3 IS NULL OR d.id = ?3)
           AND (?5 = 0 OR d.collection_id IN (SELECT id FROM collections WHERE cloud_allowed = 1))
           AND NOT EXISTS (SELECT 1 FROM chunk_embeddings e WHERE e.chunk_id = c.id AND e.model = ?1)
         ORDER BY c.id LIMIT ?4",
    )?;
    let rows = stmt.query_map(
        params![model, collection_id, document_id, limit as i64, cloud_only],
        |r| {
            Ok(Pending {
                id: r.get(0)?,
                text: embedding_text(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?),
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Remove vectors made by other models (their dimension tables stay).
fn drop_stale(conn: &Connection, model: &str, dim: usize) -> Result<()> {
    let table = table_name(dim);
    conn.execute(
        &format!("DELETE FROM {table} WHERE rowid IN (SELECT chunk_id FROM chunk_embeddings WHERE model != ?1)"),
        [model],
    )?;
    conn.execute("DELETE FROM chunk_embeddings WHERE model != ?1", [model])?;
    Ok(())
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct EmbedProgress {
    pub done: i64,
    pub remaining: i64,
}

/// Embed chunks that lack a vector from `embedder`'s model, `batch` at a time.
/// Stops when `should_stop` returns true. Resumable: commit per batch.
pub fn embed_pending(
    conn: &Connection,
    embedder: &dyn Embedder,
    collection_id: Option<i64>,
    document_id: Option<i64>,
    batch: usize,
    progress: &mut dyn FnMut(EmbedProgress),
    should_stop: &dyn Fn() -> bool,
) -> Result<EmbedProgress> {
    let model = embedder.model_id().to_string();
    let dim = embedder.dim();
    let batch = batch.max(embedder.batch_size());
    // A cloud model only sees libraries that allow cloud models.
    let cloud_only = embedder.is_remote();
    ensure_table(conn, dim)?;
    // One active model at a time: vectors from another model are not comparable.
    drop_stale(conn, &model, dim)?;
    if let Some(c) = collection_id {
        conn.execute(
            "UPDATE collections SET embedding_model = ?1, embedding_dim = ?2 WHERE id = ?3",
            params![model, dim as i64, c],
        )?;
    } else {
        conn.execute(
            "UPDATE collections SET embedding_model = ?1, embedding_dim = ?2",
            params![model, dim as i64],
        )?;
    }
    let remaining_total = |conn: &Connection| -> Result<i64> {
        Ok(conn.query_row(
            "SELECT count(*) FROM chunks c JOIN documents d ON d.id = c.document_id
             WHERE d.status = 'indexed' AND (?2 IS NULL OR d.collection_id = ?2) AND (?3 IS NULL OR d.id = ?3)
               AND (?4 = 0 OR d.collection_id IN (SELECT id FROM collections WHERE cloud_allowed = 1))
               AND NOT EXISTS (SELECT 1 FROM chunk_embeddings e WHERE e.chunk_id = c.id AND e.model = ?1)",
            params![model, collection_id, document_id, cloud_only],
            |r| r.get(0),
        )?)
    };
    let mut state = EmbedProgress {
        done: 0,
        remaining: remaining_total(conn)?,
    };
    progress(state);
    while !should_stop() {
        let rows = pending(conn, &model, collection_id, document_id, cloud_only, batch)?;
        if rows.is_empty() {
            break;
        }
        let texts: Vec<String> = rows.iter().map(|p| p.text.clone()).collect();
        let vectors = embedder.embed_documents(&texts)?;
        if vectors.len() != rows.len() {
            return Err(Error::Inference(format!(
                "embedder returned {} vectors for {} texts",
                vectors.len(),
                rows.len()
            )));
        }
        let tx = conn.unchecked_transaction()?;
        {
            let mut ins = tx.prepare_cached(&format!(
                "INSERT OR REPLACE INTO {}(rowid, embedding) VALUES (?1, ?2)",
                table_name(dim)
            ))?;
            let mut mark =
                tx.prepare_cached("INSERT OR REPLACE INTO chunk_embeddings (chunk_id, model) VALUES (?1, ?2)")?;
            for (row, v) in rows.iter().zip(&vectors) {
                if v.len() != dim {
                    return Err(Error::Inference(format!(
                        "expected {dim}-dimensional vectors, got {}",
                        v.len()
                    )));
                }
                ins.execute(params![row.id, f32_bytes(v)])?;
                mark.execute(params![row.id, model])?;
            }
        }
        tx.commit()?;
        state.done += rows.len() as i64;
        state.remaining = (state.remaining - rows.len() as i64).max(0);
        progress(state);
    }
    Ok(state)
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Nearest chunks to `query` by cosine distance (smaller is closer).
/// `document_id` / `collection_id` restrict the candidates.
pub fn knn(
    conn: &Connection,
    dim: usize,
    query: &[f32],
    k: usize,
    collection_id: Option<i64>,
    document_id: Option<i64>,
) -> Result<Vec<(i64, f64)>> {
    if query.len() != dim {
        return Err(Error::Inference(format!(
            "query vector has {} dimensions, index has {dim}",
            query.len()
        )));
    }
    if !vector_tables(conn)?.contains(&table_name(dim)) {
        return Ok(Vec::new());
    }
    let q = f32_bytes(query);
    let table = table_name(dim);
    let scope = match (collection_id, document_id) {
        (_, Some(_)) => Some("rowid IN (SELECT id FROM chunks WHERE document_id = ?3)"),
        (Some(_), None) => Some(
            "rowid IN (SELECT c.id FROM chunks c JOIN documents d ON d.id = c.document_id WHERE d.collection_id = ?3)",
        ),
        (None, None) => None,
    };
    let bind = document_id.or(collection_id);
    let sql = match scope {
        Some(s) => format!("SELECT rowid, distance FROM {table} WHERE embedding MATCH ?1 AND k = ?2 AND {s}"),
        None => format!("SELECT rowid, distance FROM {table} WHERE embedding MATCH ?1 AND k = ?2"),
    };
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = match bind {
        Some(b) if scope.is_some() => stmt.query(params![q, k as i64, b])?,
        _ => stmt.query(params![q, k as i64])?,
    };
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?));
    }
    Ok(out)
}

/// Vectors of a document's chunks, keyed by a hash of the embedded text, kept
/// across a re-index so unchanged chunks don't have to be embedded again.
pub struct SavedVectors(std::collections::HashMap<[u8; 32], Vec<SavedVector>>);

/// (vector table, model, vector bytes)
type SavedVector = (String, String, Vec<u8>);

fn text_key(heading: &str, text: &str) -> [u8; 32] {
    *blake3::hash(embedding_text(heading, text).as_bytes()).as_bytes()
}

/// Read a document's vectors before its chunks are replaced.
pub fn save_document(conn: &Connection, document_id: i64) -> Result<SavedVectors> {
    let mut saved: std::collections::HashMap<[u8; 32], Vec<SavedVector>> = std::collections::HashMap::new();
    for table in vector_tables(conn)? {
        let mut stmt = conn.prepare(&format!(
            "SELECT c.heading, c.text, e.model, v.embedding FROM chunks c
             JOIN chunk_embeddings e ON e.chunk_id = c.id
             JOIN {table} v ON v.rowid = c.id
             WHERE c.document_id = ?1"
        ))?;
        let mut rows = stmt.query([document_id])?;
        while let Some(r) = rows.next()? {
            let key = text_key(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
            let model: String = r.get(2)?;
            // Repeated text (boilerplate) has one vector per table and model.
            let entries = saved.entry(key).or_default();
            if !entries.iter().any(|(t, m, _)| *t == table && *m == model) {
                entries.push((table.clone(), model, r.get(3)?));
            }
        }
    }
    Ok(SavedVectors(saved))
}

/// Give a re-indexed document's chunks the saved vectors of identical text.
/// Returns how many chunks got a vector back.
pub fn restore_document(conn: &Connection, document_id: i64, saved: &SavedVectors) -> Result<usize> {
    if saved.0.is_empty() {
        return Ok(0);
    }
    let mut stmt = conn.prepare("SELECT id, heading, text FROM chunks WHERE document_id = ?1")?;
    let chunks = stmt
        .query_map([document_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut mark = conn.prepare_cached("INSERT OR REPLACE INTO chunk_embeddings (chunk_id, model) VALUES (?1, ?2)")?;
    let mut restored = 0;
    for (id, heading, text) in chunks {
        let Some(entries) = saved.0.get(&text_key(&heading, &text)) else {
            continue;
        };
        for (table, model, vector) in entries {
            // vec0 tables ignore OR REPLACE: clear the row first.
            conn.prepare_cached(&format!("DELETE FROM {table} WHERE rowid = ?1"))?
                .execute([id])?;
            conn.prepare_cached(&format!("INSERT INTO {table}(rowid, embedding) VALUES (?1, ?2)"))?
                .execute(params![id, vector])?;
            mark.execute(params![id, model])?;
        }
        restored += 1;
    }
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    /// Deterministic toy embedder: bag of letters in 8 buckets.
    struct Toy;
    impl Embedder for Toy {
        fn model_id(&self) -> &str {
            "toy"
        }
        fn dim(&self) -> usize {
            8
        }
        fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|t| vec_of(t)).collect())
        }
        fn embed_query(&self, q: &str) -> Result<Vec<f32>> {
            Ok(vec_of(q))
        }
    }
    fn vec_of(t: &str) -> Vec<f32> {
        let mut v = [0.01f32; 8];
        for b in t.to_lowercase().bytes() {
            v[(b % 8) as usize] += 1.0;
        }
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / n).collect()
    }

    fn setup() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("t.db")).unwrap();
        let c = db.connection();
        c.execute("INSERT INTO collections(name) VALUES ('c')", []).unwrap();
        c.execute(
            "INSERT INTO sources(collection_id, path, kind) VALUES (1, '/x', 'folder')",
            [],
        )
        .unwrap();
        for d in 1..=2 {
            c.execute(
                "INSERT INTO documents(collection_id, source_id, path, kind, size_bytes, mtime_ns, status) VALUES (1, 1, ?1, 'text', 1, 1, 'indexed')",
                [format!("/x/{d}.txt")],
            )
            .unwrap();
        }
        for (i, (doc, text)) in [
            (1, "alpha beta"),
            (1, "gamma delta"),
            (2, "alpha epsilon"),
            (2, "zeta eta theta"),
        ]
        .iter()
        .enumerate()
        {
            c.execute(
                "INSERT INTO chunks(document_id, seq, byte_start, byte_end, heading, text, token_estimate) VALUES (?1, ?2, 0, 1, '', ?3, 1)",
                params![doc, i as i64, text],
            )
            .unwrap();
        }
        (dir, db)
    }

    #[test]
    fn embeds_resumes_searches_and_scopes() {
        let (_d, db) = setup();
        let c = db.connection();
        let mut batches = 0;
        let p = embed_pending(c, &Toy, None, None, 3, &mut |_| batches += 1, &|| false).unwrap();
        assert_eq!(p.done, 4);
        assert_eq!(stats(c, Some("toy")).unwrap().embedded_chunks, 4);
        // Nothing left; a second run is a no-op.
        assert_eq!(
            embed_pending(c, &Toy, None, None, 3, &mut |_| {}, &|| false)
                .unwrap()
                .done,
            0
        );

        let q = Toy.embed_query("alpha beta").unwrap();
        let hits = knn(c, 8, &q, 4, None, None).unwrap();
        assert_eq!(hits[0].0, 1, "exact text is the nearest");
        assert!(hits[0].1 < 0.01);
        let scoped = knn(c, 8, &q, 4, None, Some(2)).unwrap();
        assert!(scoped.iter().all(|(id, _)| *id == 3 || *id == 4));
        let by_collection = knn(c, 8, &q, 4, Some(1), None).unwrap();
        assert_eq!(by_collection.len(), 4);
        assert!(knn(c, 8, &q, 4, Some(99), None).unwrap().is_empty());

        // Removing a document's vectors then its chunks leaves no orphans.
        clear_document(c, 1).unwrap();
        c.execute("DELETE FROM chunks WHERE document_id = 1", []).unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM chunk_embeddings", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(knn(c, 8, &q, 10, None, None).unwrap().len(), 2);
    }

    #[test]
    fn resumable_stop() {
        let (_d, db) = setup();
        let c = db.connection();
        let calls = std::cell::Cell::new(0);
        let p = embed_pending(c, &Toy, None, None, 1, &mut |_| {}, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 2
        })
        .unwrap();
        assert_eq!(p.done, 2);
        assert_eq!(
            embed_pending(c, &Toy, None, None, 8, &mut |_| {}, &|| false)
                .unwrap()
                .done,
            2
        );
    }
}
