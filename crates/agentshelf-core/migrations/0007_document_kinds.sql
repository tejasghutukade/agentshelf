-- More document kinds (Word, spreadsheets, CSV, then PowerPoint, HTML and
-- technical text formats). `kind` was limited by a CHECK, which SQLite can't
-- alter, so the table is rebuilt (SQLite's documented 12-step procedure; the
-- migration runner turns foreign keys off around migrations, or dropping the
-- old table would cascade into every page, section and chunk). Kinds are
-- validated in Rust (DocKind) from now on.
--
-- Also: `notice`, a short note shown to users and agents about how a document
-- was read (e.g. "has tracked changes: the accepted text is indexed").

CREATE TABLE documents_new (
    id                 INTEGER PRIMARY KEY,
    collection_id      INTEGER NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
    source_id          INTEGER NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    path               TEXT    NOT NULL,
    kind               TEXT    NOT NULL,
    title              TEXT,
    size_bytes         INTEGER NOT NULL,
    mtime_ns           INTEGER NOT NULL,
    content_hash       TEXT,              -- BLAKE3, hex
    parser_version     INTEGER NOT NULL DEFAULT 0,
    status             TEXT    NOT NULL CHECK (status IN ('pending', 'indexed', 'error', 'missing')),
    error              TEXT,
    page_count         INTEGER,
    pages_without_text INTEGER,
    text_bytes         INTEGER,
    chunk_count        INTEGER,
    indexed_at         TEXT,
    blank_pages        INTEGER,
    notice             TEXT,
    UNIQUE (collection_id, path)
) STRICT;

INSERT INTO documents_new (id, collection_id, source_id, path, kind, title, size_bytes, mtime_ns, content_hash,
    parser_version, status, error, page_count, pages_without_text, text_bytes, chunk_count, indexed_at, blank_pages)
SELECT id, collection_id, source_id, path, kind, title, size_bytes, mtime_ns, content_hash,
    parser_version, status, error, page_count, pages_without_text, text_bytes, chunk_count, indexed_at, blank_pages
FROM documents;

DROP TABLE documents;
ALTER TABLE documents_new RENAME TO documents;
CREATE INDEX documents_source ON documents (source_id);
