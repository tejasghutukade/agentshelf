-- M1: documents, their structure, chunks and keyword indexes.
--
-- Offsets are UTF-8 byte offsets into a document's extracted text. Chunks
-- partition that text exactly (every byte belongs to exactly one chunk), so
-- the full text is the concatenation of a document's chunks in `seq` order.
-- For plain-text and Markdown files the extracted text is the file itself.

CREATE TABLE documents (
    id                 INTEGER PRIMARY KEY,
    collection_id      INTEGER NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
    source_id          INTEGER NOT NULL REFERENCES sources (id) ON DELETE CASCADE,
    path               TEXT    NOT NULL,
    kind               TEXT    NOT NULL CHECK (kind IN ('text', 'markdown', 'pdf')),
    title              TEXT,
    size_bytes         INTEGER NOT NULL,
    mtime_ns           INTEGER NOT NULL,
    content_hash       TEXT,              -- BLAKE3, hex
    parser_version     INTEGER NOT NULL DEFAULT 0,
    status             TEXT    NOT NULL CHECK (status IN ('pending', 'indexed', 'error', 'missing')),
    error              TEXT,
    page_count         INTEGER,
    pages_without_text INTEGER,           -- PDF pages with no text layer (need OCR, M6)
    text_bytes         INTEGER,
    chunk_count        INTEGER,
    indexed_at         TEXT,
    UNIQUE (collection_id, path)
) STRICT;

CREATE INDEX documents_source ON documents (source_id);

-- Page spans within the extracted text (PDF only). Coordinates are PDF points.
CREATE TABLE pages (
    document_id INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    page_no     INTEGER NOT NULL,         -- 1-based
    byte_start  INTEGER NOT NULL,
    byte_end    INTEGER NOT NULL,
    width       REAL,
    height      REAL,
    has_text    INTEGER NOT NULL CHECK (has_text IN (0, 1)),
    PRIMARY KEY (document_id, page_no)
) STRICT, WITHOUT ROWID;

-- The document outline (headings, PDF bookmarks).
CREATE TABLE sections (
    id          INTEGER PRIMARY KEY,
    document_id INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    parent_id   INTEGER REFERENCES sections (id) ON DELETE CASCADE,
    seq         INTEGER NOT NULL,
    level       INTEGER NOT NULL,
    title       TEXT    NOT NULL,
    byte_start  INTEGER NOT NULL,
    byte_end    INTEGER NOT NULL,
    page_start  INTEGER,
    page_end    INTEGER
) STRICT;

CREATE INDEX sections_document ON sections (document_id, seq);

CREATE TABLE chunks (
    id             INTEGER PRIMARY KEY,
    document_id    INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    section_id     INTEGER REFERENCES sections (id) ON DELETE SET NULL,
    seq            INTEGER NOT NULL,
    byte_start     INTEGER NOT NULL,
    byte_end       INTEGER NOT NULL,
    page_start     INTEGER,
    page_end       INTEGER,
    -- Contextual header ("Title › Section › Subsection"). Indexed for search,
    -- never part of the source text.
    heading        TEXT    NOT NULL DEFAULT '',
    text           TEXT    NOT NULL,
    token_estimate INTEGER NOT NULL,
    -- PDF only: JSON [[page, x0, y0, x1, y1], ...] in PDF points, origin bottom-left.
    boxes          TEXT
) STRICT;

CREATE UNIQUE INDEX chunks_document_seq ON chunks (document_id, seq);
CREATE INDEX chunks_document_start ON chunks (document_id, byte_start);

-- Word search (BM25) over the contextual header and the text.
CREATE VIRTUAL TABLE chunks_fts USING fts5(
    heading, text,
    content = 'chunks', content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);

-- Exact substring search: codes, IDs, error strings, partial words.
CREATE VIRTUAL TABLE chunks_trigram USING fts5(
    text,
    content = 'chunks', content_rowid = 'id',
    tokenize = 'trigram'
);

CREATE TRIGGER chunks_ai AFTER INSERT ON chunks BEGIN
    INSERT INTO chunks_fts (rowid, heading, text) VALUES (new.id, new.heading, new.text);
    INSERT INTO chunks_trigram (rowid, text) VALUES (new.id, new.text);
END;

CREATE TRIGGER chunks_ad AFTER DELETE ON chunks BEGIN
    INSERT INTO chunks_fts (chunks_fts, rowid, heading, text) VALUES ('delete', old.id, old.heading, old.text);
    INSERT INTO chunks_trigram (chunks_trigram, rowid, text) VALUES ('delete', old.id, old.text);
END;

CREATE TRIGGER chunks_au AFTER UPDATE OF heading, text ON chunks BEGIN
    INSERT INTO chunks_fts (chunks_fts, rowid, heading, text) VALUES ('delete', old.id, old.heading, old.text);
    INSERT INTO chunks_trigram (chunks_trigram, rowid, text) VALUES ('delete', old.id, old.text);
    INSERT INTO chunks_fts (rowid, heading, text) VALUES (new.id, new.heading, new.text);
    INSERT INTO chunks_trigram (rowid, text) VALUES (new.id, new.text);
END;
