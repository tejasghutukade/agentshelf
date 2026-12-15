//! Collections, sources and sync.
//!
//! Sources are files or folders linked by path; files are never copied. Sync
//! walks the sources, detects new, changed and missing files (size + mtime,
//! then BLAKE3 content hash), and re-indexes only what changed.

use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::index;
use crate::parse::DocKind;

#[derive(Debug, Clone, Serialize)]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub cloud_allowed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceInfo {
    pub id: i64,
    pub collection_id: i64,
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocumentInfo {
    pub id: i64,
    pub collection_id: i64,
    pub path: String,
    pub kind: String,
    pub title: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub size_bytes: i64,
    pub page_count: Option<i64>,
    /// Image-only pages (scans) that need OCR.
    pub pages_without_text: Option<i64>,
    pub blank_pages: Option<i64>,
    pub chunk_count: Option<i64>,
    /// Length of the extracted text in bytes (offsets in refs are into it).
    pub text_bytes: Option<i64>,
    pub indexed_at: Option<String>,
    /// How the document was read, when users and agents should know (e.g.
    /// "has tracked changes: the accepted text is indexed").
    pub notice: Option<String>,
}

/// One file's outcome during a sync.
#[derive(Debug, Clone, Serialize)]
pub struct SyncItem {
    pub path: String,
    pub outcome: SyncOutcome,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOutcome {
    Added,
    Updated,
    Unchanged,
    Missing,
    Failed,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub missing: usize,
    pub failed: usize,
    pub items: Vec<SyncItem>,
}

impl SyncReport {
    fn record(&mut self, item: SyncItem) {
        match item.outcome {
            SyncOutcome::Added => self.added += 1,
            SyncOutcome::Updated => self.updated += 1,
            SyncOutcome::Unchanged => self.unchanged += 1,
            SyncOutcome::Missing => self.missing += 1,
            SyncOutcome::Failed => self.failed += 1,
        }
        self.items.push(item);
    }
}

pub fn create_collection(conn: &Connection, name: &str) -> Result<Collection> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::InvalidInput("collection name is empty".into()));
    }
    conn.execute("INSERT INTO collections (name) VALUES (?1)", [name])
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
                Error::InvalidInput(format!("collection '{name}' already exists"))
            }
            other => other.into(),
        })?;
    Ok(Collection {
        id: conn.last_insert_rowid(),
        name: name.to_string(),
        cloud_allowed: false,
    })
}

pub fn collection_by_name(conn: &Connection, name: &str) -> Result<Option<Collection>> {
    Ok(conn
        .query_row(
            "SELECT id, name, cloud_allowed FROM collections WHERE name = ?1",
            [name],
            |r| {
                Ok(Collection {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    cloud_allowed: r.get(2)?,
                })
            },
        )
        .optional()?)
}

pub fn ensure_collection(conn: &Connection, name: &str) -> Result<Collection> {
    match collection_by_name(conn, name)? {
        Some(c) => Ok(c),
        None => create_collection(conn, name),
    }
}

pub fn collections(conn: &Connection) -> Result<Vec<Collection>> {
    let mut stmt = conn.prepare("SELECT id, name, cloud_allowed FROM collections ORDER BY name")?;
    let rows = stmt.query_map([], |r| {
        Ok(Collection {
            id: r.get(0)?,
            name: r.get(1)?,
            cloud_allowed: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A collection with its size, for library pickers.
#[derive(Debug, Clone, Serialize)]
pub struct CollectionSummary {
    pub id: i64,
    pub name: String,
    pub cloud_allowed: bool,
    pub documents: i64,
    pub pages: i64,
    pub sources: i64,
}

pub fn collection_summaries(conn: &Connection) -> Result<Vec<CollectionSummary>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.name, c.cloud_allowed,
                (SELECT COUNT(*) FROM documents d WHERE d.collection_id = c.id AND d.status != 'missing'),
                (SELECT COALESCE(SUM(d.page_count), 0) FROM documents d WHERE d.collection_id = c.id AND d.status != 'missing'),
                (SELECT COUNT(*) FROM sources s WHERE s.collection_id = c.id)
         FROM collections c ORDER BY c.name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(CollectionSummary {
            id: r.get(0)?,
            name: r.get(1)?,
            cloud_allowed: r.get(2)?,
            documents: r.get(3)?,
            pages: r.get(4)?,
            sources: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn collection_by_id(conn: &Connection, id: i64) -> Result<Collection> {
    conn.query_row(
        "SELECT id, name, cloud_allowed FROM collections WHERE id = ?1",
        [id],
        |r| {
            Ok(Collection {
                id: r.get(0)?,
                name: r.get(1)?,
                cloud_allowed: r.get(2)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("collection {id}")))
}

pub fn rename_collection(conn: &Connection, id: i64, name: &str) -> Result<Collection> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::InvalidInput("collection name is empty".into()));
    }
    collection_by_id(conn, id)?;
    conn.execute("UPDATE collections SET name = ?1 WHERE id = ?2", params![name, id])
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
                Error::InvalidInput(format!("collection '{name}' already exists"))
            }
            other => other.into(),
        })?;
    collection_by_id(conn, id)
}

/// Delete a collection with its sources and index. Linked files are untouched.
pub fn delete_collection(conn: &Connection, id: i64) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let docs: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM documents WHERE collection_id = ?1")?;
        stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for doc in docs {
        index::clear_document(&tx, doc)?;
    }
    let deleted = tx.execute("DELETE FROM collections WHERE id = ?1", [id])? > 0;
    tx.commit()?;
    Ok(deleted)
}

/// Record whether cloud models may see this collection (no cloud models exist yet).
pub fn set_cloud_allowed(conn: &Connection, id: i64, allowed: bool) -> Result<Collection> {
    collection_by_id(conn, id)?;
    conn.execute(
        "UPDATE collections SET cloud_allowed = ?1 WHERE id = ?2",
        params![allowed, id],
    )?;
    collection_by_id(conn, id)
}

/// Normalize a user-supplied path to an absolute, canonical form.
pub fn canonical_path(path: &Path) -> Result<PathBuf> {
    dunce::canonicalize(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Link a file or folder into a collection. Idempotent.
pub fn add_source(conn: &Connection, collection_id: i64, path: &Path) -> Result<SourceInfo> {
    let path = canonical_path(path)?;
    let meta = std::fs::metadata(&path).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    let kind = if meta.is_dir() { "folder" } else { "file" };
    if kind == "file" && DocKind::from_path(&path).is_none() {
        return Err(Error::InvalidInput(format!(
            "unsupported file type: {} (supported: .txt, .md, .markdown, .pdf)",
            path.display()
        )));
    }
    let path_str = path_to_string(&path)?;
    conn.execute(
        "INSERT INTO sources (collection_id, path, kind) VALUES (?1, ?2, ?3) ON CONFLICT (collection_id, path) DO NOTHING",
        params![collection_id, path_str, kind],
    )?;
    let id = conn.query_row(
        "SELECT id FROM sources WHERE collection_id = ?1 AND path = ?2",
        params![collection_id, path_str],
        |r| r.get(0),
    )?;
    Ok(SourceInfo {
        id,
        collection_id,
        path: path_str,
        kind: kind.to_string(),
    })
}

/// Unlink a source; its documents and their index entries are removed.
pub fn remove_source(conn: &Connection, collection_id: i64, path: &Path) -> Result<bool> {
    let path_str = match canonical_path(path) {
        Ok(p) => path_to_string(&p)?,
        // The file may already be gone; match the stored path as given.
        Err(_) => path.to_string_lossy().into_owned(),
    };
    let tx = conn.unchecked_transaction()?;
    let id: Option<i64> = tx
        .query_row(
            "SELECT id FROM sources WHERE collection_id = ?1 AND path = ?2",
            params![collection_id, path_str],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = id else { return Ok(false) };
    let docs: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM documents WHERE source_id = ?1")?;
        stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for doc in docs {
        index::clear_document(&tx, doc)?;
    }
    tx.execute("DELETE FROM sources WHERE id = ?1", [id])?;
    tx.commit()?;
    Ok(true)
}

pub fn sources(conn: &Connection, collection_id: i64) -> Result<Vec<SourceInfo>> {
    let mut stmt =
        conn.prepare("SELECT id, collection_id, path, kind FROM sources WHERE collection_id = ?1 ORDER BY path")?;
    let rows = stmt.query_map([collection_id], |r| {
        Ok(SourceInfo {
            id: r.get(0)?,
            collection_id: r.get(1)?,
            path: r.get(2)?,
            kind: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn documents(conn: &Connection, collection_id: Option<i64>) -> Result<Vec<DocumentInfo>> {
    let mut stmt = conn.prepare(
        "SELECT id, collection_id, path, kind, title, status, error, size_bytes, page_count, pages_without_text, chunk_count, indexed_at, blank_pages, text_bytes, notice
         FROM documents WHERE ?1 IS NULL OR collection_id = ?1 ORDER BY path",
    )?;
    let rows = stmt.query_map([collection_id], |r| {
        Ok(DocumentInfo {
            id: r.get(0)?,
            collection_id: r.get(1)?,
            path: r.get(2)?,
            kind: r.get(3)?,
            title: r.get(4)?,
            status: r.get(5)?,
            error: r.get(6)?,
            size_bytes: r.get(7)?,
            page_count: r.get(8)?,
            pages_without_text: r.get(9)?,
            chunk_count: r.get(10)?,
            indexed_at: r.get(11)?,
            blank_pages: r.get(12)?,
            text_bytes: r.get(13)?,
            notice: r.get(14)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Sync every source of a collection. `progress` sees each item as it completes.
pub fn sync(conn: &Connection, collection_id: i64, progress: &mut dyn FnMut(&SyncItem)) -> Result<SyncReport> {
    let mut report = SyncReport::default();
    let mut seen: HashSet<String> = HashSet::new();

    for source in sources(conn, collection_id)? {
        let source_path = PathBuf::from(&source.path);
        let files = if source.kind == "file" {
            if source_path.is_file() {
                vec![source_path.clone()]
            } else {
                Vec::new()
            }
        } else {
            walk_folder(&source_path)
        };
        for file in files {
            let Ok(path_str) = path_to_string(&file) else { continue };
            if !seen.insert(path_str.clone()) {
                continue; // already handled via another source
            }
            let item = match sync_file(conn, collection_id, source.id, &file, &path_str) {
                Ok(item) => item,
                Err(e) => SyncItem {
                    path: path_str,
                    outcome: SyncOutcome::Failed,
                    detail: Some(e.to_string()),
                },
            };
            progress(&item);
            report.record(item);
        }
    }

    // Documents whose files disappeared keep their index but are marked missing.
    let gone: Vec<(i64, String)> = {
        let mut stmt =
            conn.prepare("SELECT id, path FROM documents WHERE collection_id = ?1 AND status != 'missing'")?;
        stmt.query_map([collection_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, path)| !seen.contains(path))
            .collect()
    };
    for (id, path) in gone {
        conn.execute("UPDATE documents SET status = 'missing' WHERE id = ?1", [id])?;
        let item = SyncItem {
            path,
            outcome: SyncOutcome::Missing,
            detail: None,
        };
        progress(&item);
        report.record(item);
    }
    Ok(report)
}

fn walk_folder(root: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(root)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0 || (!e.file_name().to_string_lossy().starts_with('.') && !is_saved_page_assets(e))
        })
        .filter_map(|e| e.ok())
        // A symlink to a file counts as that file (links to folders are not followed).
        .filter(|e| {
            (e.file_type().is_file() || (e.path_is_symlink() && e.path().is_file()))
                && DocKind::from_path(e.path()).is_some()
        })
        .map(|e| e.into_path())
        .collect()
}

/// `Page_files/` beside `Page.html` (or .htm) holds what a browser saved with
/// the page (ads, trackers, frames), not documents.
fn is_saved_page_assets(e: &walkdir::DirEntry) -> bool {
    if !e.file_type().is_dir() {
        return false;
    }
    let name = e.file_name().to_string_lossy();
    let Some(stem) = name.strip_suffix("_files") else {
        return false;
    };
    let parent = e.path().parent().unwrap_or(Path::new(""));
    ["html", "htm", "xhtml"]
        .iter()
        .any(|ext| parent.join(format!("{stem}.{ext}")).is_file())
}

struct Existing {
    id: i64,
    size: i64,
    mtime: i64,
    hash: Option<String>,
    parser_version: i64,
    status: String,
}

fn sync_file(conn: &Connection, collection_id: i64, source_id: i64, file: &Path, path_str: &str) -> Result<SyncItem> {
    let kind = DocKind::from_path(file).ok_or_else(|| Error::InvalidInput(format!("unsupported file: {path_str}")))?;
    let meta = std::fs::metadata(file).map_err(|source| Error::Io {
        path: file.to_path_buf(),
        source,
    })?;
    let size = meta.len() as i64;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos().min(i64::MAX as u128) as i64);

    let existing: Option<Existing> = conn
        .query_row(
            "SELECT id, size_bytes, mtime_ns, content_hash, parser_version, status FROM documents WHERE collection_id = ?1 AND path = ?2",
            params![collection_id, path_str],
            |r| {
                Ok(Existing {
                    id: r.get(0)?,
                    size: r.get(1)?,
                    mtime: r.get(2)?,
                    hash: r.get(3)?,
                    parser_version: r.get(4)?,
                    status: r.get(5)?,
                })
            },
        )
        .optional()?;
    let current_parser = kind.parser_version();
    let unchanged_item = || SyncItem {
        path: path_str.to_string(),
        outcome: SyncOutcome::Unchanged,
        detail: None,
    };

    if let Some(e) = &existing
        && e.status == "indexed"
        && e.parser_version == current_parser
        && e.size == size
        && e.mtime == mtime
    {
        return Ok(unchanged_item());
    }

    let hash = hash_file(file)?;
    if let Some(e) = &existing
        && e.status == "indexed"
        && e.parser_version == current_parser
        && e.hash.as_deref() == Some(hash.as_str())
    {
        // Touched but not changed (or moved back): refresh the stat fields only.
        conn.execute(
            "UPDATE documents SET size_bytes = ?1, mtime_ns = ?2 WHERE id = ?3",
            params![size, mtime, e.id],
        )?;
        return Ok(unchanged_item());
    }

    let doc_id = match &existing {
        Some(e) => e.id,
        None => {
            conn.execute(
                "INSERT INTO documents (collection_id, source_id, path, kind, size_bytes, mtime_ns, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending')",
                params![collection_id, source_id, path_str, kind.as_str(), size, mtime],
            )?;
            conn.last_insert_rowid()
        }
    };
    let fallback_title = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path_str.to_string());

    let tx = conn.unchecked_transaction()?;
    if existing
        .as_ref()
        .is_some_and(|e| e.hash.as_deref() != Some(hash.as_str()))
    {
        // The file's content changed: earlier OCR no longer describes it.
        tx.execute("DELETE FROM ocr_pages WHERE document_id = ?1", [doc_id])?;
    }
    match index::index_document(&tx, doc_id, kind, file, &fallback_title) {
        Ok(stats) => {
            store_stats(&tx, doc_id, source_id, kind, size, mtime, &hash, current_parser, &stats)?;
            tx.commit()?;
            let detail = match (stats.page_count, stats.pages_without_text) {
                (Some(pages), Some(0)) => Some(format!("{pages} pages, {} chunks", stats.chunk_count)),
                (Some(pages), Some(blank)) => Some(format!(
                    "{pages} pages, {} chunks; {blank} scanned pages to read with OCR",
                    stats.chunk_count
                )),
                _ => Some(format!("{} chunks", stats.chunk_count)),
            };
            let outcome = if existing.is_some() {
                SyncOutcome::Updated
            } else {
                SyncOutcome::Added
            };
            Ok(SyncItem {
                path: path_str.to_string(),
                outcome,
                detail,
            })
        }
        Err(err) => {
            drop(tx); // roll back partial index rows
            conn.execute(
                "UPDATE documents SET status = 'error', error = ?1, size_bytes = ?2, mtime_ns = ?3 WHERE id = ?4",
                params![err.to_string(), size, mtime, doc_id],
            )?;
            Ok(SyncItem {
                path: path_str.to_string(),
                outcome: SyncOutcome::Failed,
                detail: Some(err.to_string()),
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn store_stats(
    tx: &rusqlite::Transaction,
    doc_id: i64,
    source_id: i64,
    kind: DocKind,
    size: i64,
    mtime: i64,
    hash: &str,
    parser_version: i64,
    stats: &index::IndexStats,
) -> Result<()> {
    tx.execute(
        "UPDATE documents SET source_id = ?1, kind = ?2, title = ?3, size_bytes = ?4, mtime_ns = ?5, content_hash = ?6,
           parser_version = ?7, status = 'indexed', error = NULL, page_count = ?8, pages_without_text = ?9,
           text_bytes = ?10, chunk_count = ?11, indexed_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), blank_pages = ?13,
           notice = ?14
         WHERE id = ?12",
        params![
            source_id,
            kind.as_str(),
            stats.title,
            size,
            mtime,
            hash,
            parser_version,
            stats.page_count,
            stats.pages_without_text,
            stats.text_bytes as i64,
            stats.chunk_count as i64,
            doc_id,
            stats.blank_pages,
            stats.notice
        ],
    )?;
    Ok(())
}

/// Re-index a document from its file as it is now, keeping its hash and
/// cached OCR. Offsets and chunks are rebuilt (their ids change), so any
/// embeddings for the document are recomputed on the next embedding run.
pub fn reindex_document(conn: &Connection, document_id: i64) -> Result<()> {
    let (path, kind, source_id, size, mtime, hash, parser): (String, String, i64, i64, i64, Option<String>, i64) = conn
        .query_row(
            "SELECT path, kind, source_id, size_bytes, mtime_ns, content_hash, parser_version FROM documents WHERE id = ?1",
            [document_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("document {document_id}")))?;
    let kind = DocKind::parse_str(&kind).ok_or_else(|| Error::InvalidInput(format!("unknown kind {kind}")))?;
    let file = Path::new(&path);
    let fallback = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());
    let tx = conn.unchecked_transaction()?;
    let stats = index::index_document(&tx, document_id, kind, file, &fallback)?;
    store_stats(
        &tx,
        document_id,
        source_id,
        kind,
        size,
        mtime,
        hash.as_deref().unwrap_or(""),
        parser,
        &stats,
    )?;
    tx.commit()?;
    Ok(())
}

fn hash_file(path: &Path) -> Result<String> {
    let io = |source| Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(io)?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher).map_err(io)?;
    Ok(hasher.finalize().to_hex().to_string())
}

fn path_to_string(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| Error::InvalidInput(format!("path is not valid UTF-8: {}", path.display())))
}
