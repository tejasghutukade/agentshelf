//! How much disk space agentshelf uses, for the settings screen.
//!
//! Everything is measured cheaply enough to show on demand, even for a
//! library of several gigabytes: file sizes, SQLite's page counts and a few
//! indexed counts. Walking every page (SQLite's `dbstat`) would be exact but
//! takes minutes on a large index, so the database is split into parts that
//! can be counted (extracted text, vectors, OCR output, free pages) and the
//! rest, which is the search indexes and document structure.

use std::path::Path;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::paths::AppPaths;

/// Disk use of the data folder. Sizes are bytes.
#[derive(Debug, Clone, Serialize)]
pub struct StorageUsage {
    /// Everything in the data folder.
    pub total_bytes: u64,
    pub database: DatabaseUsage,
    /// Files in the models folder, largest first.
    pub models: Vec<FileUsage>,
    pub models_bytes: u64,
    pub logs_bytes: u64,
    /// Everything else in the data folder (keys, settings files, locks).
    pub other_bytes: u64,
    pub libraries: Vec<LibraryUsage>,
}

/// The index database (`agentshelf.db` and its write-ahead log).
#[derive(Debug, Clone, Serialize)]
pub struct DatabaseUsage {
    /// The database file, its write-ahead log and shared-memory file.
    pub file_bytes: u64,
    /// The write-ahead log: recent changes not yet copied into the database.
    pub wal_bytes: u64,
    /// Text extracted from documents (chunks).
    pub text_bytes: u64,
    /// Vectors for search by meaning, all models.
    pub vector_bytes: u64,
    /// Cached OCR output for scanned pages.
    pub ocr_bytes: u64,
    /// Keyword and exact-match indexes, document structure and overhead.
    pub index_bytes: u64,
    /// Pages freed by deleted documents, reused by later indexing.
    pub free_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileUsage {
    pub name: String,
    pub bytes: u64,
}

/// One library's share of the database (estimated: the search indexes are
/// shared, and split in proportion to extracted text).
#[derive(Debug, Clone, Serialize)]
pub struct LibraryUsage {
    pub id: i64,
    pub name: String,
    pub documents: u64,
    /// Total size of the library's files on disk. They are indexed in place,
    /// not copied: this is for comparison only.
    pub source_bytes: u64,
    pub text_bytes: u64,
    pub vector_bytes: u64,
    pub estimated_bytes: u64,
}

pub fn usage(conn: &Connection, paths: &AppPaths) -> Result<StorageUsage> {
    let db_path = paths.database();
    let file = |suffix: &str| file_size(Path::new(&format!("{}{suffix}", db_path.display())));
    let wal_bytes = file("-wal");
    let file_bytes = file("") + wal_bytes + file("-shm");

    let pragma = |name: &str| -> Result<u64> {
        Ok(conn
            .query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0))?
            .max(0) as u64)
    };
    let page_size = pragma("page_size")?;
    let pages = pragma("page_count")?;
    let free_pages = pragma("freelist_count")?;
    let used_bytes = pages.saturating_sub(free_pages) * page_size;
    let free_bytes = free_pages * page_size;

    let text_bytes: i64 = conn.query_row("SELECT COALESCE(SUM(text_bytes), 0) FROM documents", [], |r| r.get(0))?;
    let ocr_bytes: i64 = conn.query_row(
        "SELECT COALESCE(SUM(length(CAST(raw AS BLOB))), 0) FROM ocr_pages",
        [],
        |r| r.get(0),
    )?;
    let mut vector_bytes = 0u64;
    let mut vector_count = 0u64;
    for table in crate::vectors::vector_tables(conn)? {
        let dim: u64 = table[5..].parse().unwrap_or(0);
        let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}_rowids"), [], |r| r.get(0))?;
        vector_count += n as u64;
        vector_bytes += n as u64 * dim * 4;
    }
    let (text_bytes, ocr_bytes) = (text_bytes.max(0) as u64, ocr_bytes.max(0) as u64);
    let index_bytes = used_bytes.saturating_sub(text_bytes + vector_bytes + ocr_bytes);

    // Per library: counts that use indexes only, so this stays fast.
    let mut libraries: Vec<LibraryUsage> = conn
        .prepare(
            "SELECT c.id, c.name, COUNT(d.id), COALESCE(SUM(d.size_bytes), 0), COALESCE(SUM(d.text_bytes), 0)
             FROM collections c LEFT JOIN documents d ON d.collection_id = c.id AND d.status != 'missing'
             GROUP BY c.id ORDER BY c.name",
        )?
        .query_map([], |r| {
            Ok(LibraryUsage {
                id: r.get(0)?,
                name: r.get(1)?,
                documents: r.get::<_, i64>(2)?.max(0) as u64,
                source_bytes: r.get::<_, i64>(3)?.max(0) as u64,
                text_bytes: r.get::<_, i64>(4)?.max(0) as u64,
                vector_bytes: 0,
                estimated_bytes: 0,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let embedded: Vec<(i64, i64)> = conn
        .prepare(
            "SELECT d.collection_id, COUNT(*) FROM chunks c
             JOIN chunk_embeddings e ON e.chunk_id = c.id
             JOIN documents d ON d.id = c.document_id GROUP BY d.collection_id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let per_vector = if vector_count > 0 {
        vector_bytes as f64 / vector_count as f64
    } else {
        0.0
    };
    for l in &mut libraries {
        let n = embedded.iter().find(|(id, _)| *id == l.id).map_or(0, |(_, n)| *n);
        l.vector_bytes = (n as f64 * per_vector) as u64;
        let share = if text_bytes > 0 {
            l.text_bytes as f64 / text_bytes as f64
        } else {
            0.0
        };
        l.estimated_bytes = l.text_bytes + l.vector_bytes + (index_bytes as f64 * share) as u64;
    }

    let mut models: Vec<FileUsage> = std::fs::read_dir(paths.models_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| FileUsage {
            name: e.file_name().to_string_lossy().into_owned(),
            bytes: dir_size(&e.path()),
        })
        .collect();
    models.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.name.cmp(&b.name)));
    let models_bytes = models.iter().map(|m| m.bytes).sum();
    let logs_bytes = dir_size(&paths.root().join("logs"));
    let total_bytes = dir_size(paths.root());
    let other_bytes = total_bytes.saturating_sub(file_bytes + models_bytes + logs_bytes);

    Ok(StorageUsage {
        total_bytes,
        database: DatabaseUsage {
            file_bytes,
            wal_bytes,
            text_bytes,
            vector_bytes,
            ocr_bytes,
            index_bytes,
            free_bytes,
        },
        models,
        models_bytes,
        logs_bytes,
        other_bytes,
        libraries,
    })
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Bytes of a file, or of every file under a folder (links not followed).
fn dir_size(path: &Path) -> u64 {
    walkdir::WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;

    #[test]
    fn counts_the_parts_of_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::at(dir.path().join("data"));
        let engine = Engine::open(&paths).unwrap();
        let docs = dir.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(
            docs.join("a.md"),
            "# Title\n\n".to_string() + &"Some words to index. ".repeat(200),
        )
        .unwrap();
        let lib = engine.ensure_collection("notes").unwrap();
        engine.add_source(lib.id, &docs).unwrap();
        engine.sync(lib.id, &mut |_| {}).unwrap();
        std::fs::create_dir_all(paths.models_dir()).unwrap();
        std::fs::write(paths.models_dir().join("model.gguf"), vec![0u8; 5000]).unwrap();

        let u = usage(engine.database().connection(), &paths).unwrap();
        assert_eq!(u.models_bytes, 5000);
        assert_eq!(u.models[0].name, "model.gguf");
        assert!(u.database.file_bytes > 0);
        assert!(u.database.text_bytes > 4000, "{:?}", u.database);
        assert_eq!(u.database.vector_bytes, 0);
        assert!(u.total_bytes >= u.database.file_bytes + u.models_bytes);
        let notes = u.libraries.iter().find(|l| l.name == "notes").unwrap();
        assert_eq!(notes.documents, 1);
        assert_eq!(notes.text_bytes, u.database.text_bytes);
        assert!(notes.source_bytes > 4000);
        assert!(notes.estimated_bytes >= notes.text_bytes);
    }
}
