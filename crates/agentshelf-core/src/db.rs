//! The single SQLite database: relational data, FTS5 keyword search and
//! sqlite-vec vectors in one file.
//!
//! Every connection gets the sqlite-vec extension, WAL journaling and
//! foreign keys. Opening a database applies any pending migrations.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Once};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use rusqlite_migration::{M, Migrations};
use serde::Serialize;

use crate::error::{Error, Result};

static MIGRATIONS: LazyLock<Migrations<'static>> = LazyLock::new(|| {
    Migrations::new(vec![
        M::up(include_str!("../migrations/0001_initial.sql")),
        M::up(include_str!("../migrations/0002_documents.sql")),
        M::up(include_str!("../migrations/0003_page_images.sql")),
        M::up(include_str!("../migrations/0004_fk_indexes.sql")),
        M::up(include_str!("../migrations/0005_embeddings.sql")),
        M::up(include_str!("../migrations/0006_ocr.sql")),
        M::up(include_str!("../migrations/0007_document_kinds.sql")).foreign_key_check(),
        M::up(include_str!("../migrations/0008_section_anchors.sql")),
    ])
});

/// Registers sqlite-vec for every connection opened afterwards in this process.
#[allow(unsafe_code)]
fn register_sqlite_vec() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: `sqlite3_vec_init` has the signature SQLite expects of an
        // extension entry point; this is the registration documented by
        // sqlite-vec. It runs once, before any connection is opened.
        unsafe {
            rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(
                    *mut rusqlite::ffi::sqlite3,
                    *mut *mut std::os::raw::c_char,
                    *const rusqlite::ffi::sqlite3_api_routines,
                ) -> std::os::raw::c_int,
            >(sqlite_vec::sqlite3_vec_init as *const ())));
        }
    });
}

/// Versions and capabilities of the storage layer, for status screens.
#[derive(Debug, Clone, Serialize)]
pub struct StorageInfo {
    pub path: PathBuf,
    pub sqlite_version: String,
    pub sqlite_vec_version: String,
    pub fts5: bool,
    pub schema_version: u32,
    pub journal_mode: String,
}

/// A handle to the agentshelf database.
pub struct Database {
    conn: Connection,
    path: PathBuf,
}

impl Database {
    /// Open (creating if needed) the database at `path` and migrate it to the
    /// latest schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        register_sqlite_vec();
        let mut conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure(&conn)?;
        verify_capabilities(&conn)?;
        // Foreign keys off while migrating: rebuilding a referenced table
        // (0007) must not cascade. Migrations that rebuild tables run
        // `foreign_key_check` before committing. (The pragma is a no-op inside
        // a transaction, so it is set here, outside the runner's.)
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        let migrated = MIGRATIONS.to_latest(&mut conn);
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrated?;
        tracing::debug!(path = %path.display(), "database ready");
        Ok(Self { conn, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn info(&self) -> Result<StorageInfo> {
        let c = &self.conn;
        Ok(StorageInfo {
            path: self.path.clone(),
            sqlite_version: c.query_row("SELECT sqlite_version()", [], |r| r.get(0))?,
            sqlite_vec_version: c.query_row("SELECT vec_version()", [], |r| r.get(0))?,
            fts5: c.query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| r.get(0))?,
            schema_version: c.query_row("PRAGMA user_version", [], |r| r.get(0))?,
            journal_mode: c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?,
        })
    }
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

/// Fail fast if the build lacks FTS5 or sqlite-vec, instead of at first search.
fn verify_capabilities(conn: &Connection) -> Result<()> {
    conn.execute_batch("CREATE VIRTUAL TABLE temp.__fts5_probe USING fts5(x); DROP TABLE temp.__fts5_probe;")
        .map_err(|_| Error::MissingCapability("FTS5"))?;
    conn.query_row("SELECT vec_version()", [], |r| r.get::<_, String>(0))
        .map_err(|_| Error::MissingCapability("sqlite-vec"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_valid() {
        MIGRATIONS.validate().unwrap();
    }

    #[test]
    fn opens_migrates_and_reports_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("t.db")).unwrap();
        let info = db.info().unwrap();
        assert!(info.fts5);
        assert!(info.sqlite_vec_version.starts_with('v'));
        assert_eq!(info.schema_version, 8);
        assert_eq!(info.journal_mode, "wal");
    }

    /// 0007 rebuilds `documents`; everything that hangs off a document must
    /// survive it (a DROP with foreign keys on would cascade it all away).
    #[test]
    fn rebuilding_documents_keeps_pages_sections_chunks_and_ocr() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            register_sqlite_vec();
            let mut conn = Connection::open(&path).unwrap();
            configure(&conn).unwrap();
            MIGRATIONS.to_version(&mut conn, 6).unwrap();
            conn.execute_batch(
                "INSERT INTO collections (id, name) VALUES (1, 'c');
                 INSERT INTO sources (id, collection_id, path, kind) VALUES (1, 1, '/d', 'folder');
                 INSERT INTO documents (id, collection_id, source_id, path, kind, size_bytes, mtime_ns, status, blank_pages)
                   VALUES (7, 1, 1, '/d/a.pdf', 'pdf', 10, 1, 'indexed', 2);
                 INSERT INTO pages (document_id, page_no, byte_start, byte_end, has_text) VALUES (7, 1, 0, 5, 1);
                 INSERT INTO sections (id, document_id, seq, level, title, byte_start, byte_end) VALUES (1, 7, 0, 1, 'S', 0, 5);
                 INSERT INTO chunks (document_id, section_id, seq, byte_start, byte_end, text, token_estimate)
                   VALUES (7, 1, 0, 0, 5, 'hello', 1);
                 INSERT INTO ocr_pages (document_id, page_no, model, raw) VALUES (7, 1, 'm', 'r');",
            )
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        let c = db.connection();
        let count = |table: &str| -> i64 {
            c.query_row(
                &format!("SELECT count(*) FROM {table} WHERE document_id = 7"),
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            (count("pages"), count("sections"), count("chunks"), count("ocr_pages")),
            (1, 1, 1, 1)
        );
        let (kind, blank): (String, i64) = c
            .query_row("SELECT kind, blank_pages FROM documents WHERE id = 7", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((kind.as_str(), blank), ("pdf", 2));
        let hits: i64 = c
            .query_row(
                "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'hello'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1, "keyword index intact");
        // New kinds are accepted, deletes still cascade.
        c.execute(
            "INSERT INTO documents (id, collection_id, source_id, path, kind, size_bytes, mtime_ns, status)
             VALUES (8, 1, 1, '/d/b.docx', 'word', 1, 1, 'pending')",
            [],
        )
        .unwrap();
        c.execute("DELETE FROM documents WHERE id = 7", []).unwrap();
        assert_eq!(count("chunks"), 0, "foreign keys are back on");
    }

    #[test]
    fn reopening_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        Database::open(&path).unwrap();
        let db = Database::open(&path).unwrap();
        assert_eq!(db.info().unwrap().schema_version, 8);
    }

    #[test]
    fn vector_and_fulltext_tables_work() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("t.db")).unwrap();
        let c = db.connection();
        c.execute_batch(
            "CREATE VIRTUAL TABLE v USING vec0(embedding float[3]);
             INSERT INTO v(rowid, embedding) VALUES (1, '[1,0,0]'), (2, '[0,1,0]');
             CREATE VIRTUAL TABLE f USING fts5(body, tokenize = 'trigram');
             INSERT INTO f(body) VALUES ('error code E-4021 on startup');",
        )
        .unwrap();
        let nearest: i64 = c
            .query_row(
                "SELECT rowid FROM v WHERE embedding MATCH '[0.9,0.1,0]' AND k = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(nearest, 1);
        let hits: i64 = c
            .query_row("SELECT count(*) FROM f WHERE f MATCH '\"4021\"'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hits, 1);
    }

    /// Every foreign-key column must lead some index, or deletes on the parent
    /// table scan the child table once per deleted row.
    #[test]
    fn foreign_key_columns_are_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("t.db")).unwrap();
        let c = db.connection();
        let tables: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%' AND name NOT LIKE 'sqlite_%'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let mut missing = Vec::new();
        for table in tables {
            let fk_cols: Vec<String> = c
                .prepare(&format!("SELECT \"from\" FROM pragma_foreign_key_list('{table}')"))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            // First column of every index (including the primary key of WITHOUT ROWID tables).
            let leading: Vec<String> = c
                .prepare(&format!(
                    "SELECT ii.name FROM pragma_index_list('{table}') il, pragma_index_info(il.name) ii WHERE ii.seqno = 0"
                ))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            // A single-column INTEGER PRIMARY KEY is the rowid: already a lookup key.
            let rowid_alias: Option<String> = c
                .query_row(
                    &format!("SELECT name FROM pragma_table_info('{table}') WHERE pk = 1 AND upper(type) = 'INTEGER' AND (SELECT count(*) FROM pragma_table_info('{table}') WHERE pk > 0) = 1"),
                    [],
                    |r| r.get(0),
                )
                .ok();
            for col in fk_cols {
                if !leading.contains(&col) && rowid_alias.as_deref() != Some(col.as_str()) {
                    missing.push(format!("{table}.{col}"));
                }
            }
        }
        assert!(missing.is_empty(), "foreign-key columns without an index: {missing:?}");
    }

    #[test]
    fn foreign_keys_cascade() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("t.db")).unwrap();
        let c = db.connection();
        c.execute("INSERT INTO collections(name) VALUES ('docs')", []).unwrap();
        c.execute(
            "INSERT INTO sources(collection_id, path, kind) VALUES (1, '/tmp/a.pdf', 'file')",
            [],
        )
        .unwrap();
        c.execute("DELETE FROM collections WHERE id = 1", []).unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM sources", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }
}
