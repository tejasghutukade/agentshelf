-- M0: foundation. Collections and the sources (files/folders) linked into them.
-- User files are referenced by path, never copied.
-- Documents, chunks, FTS5 and vector tables arrive with M1/M3.

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE collections (
    id              INTEGER PRIMARY KEY,
    name            TEXT    NOT NULL UNIQUE,
    -- Cloud model use is opt-in per collection.
    cloud_allowed   INTEGER NOT NULL DEFAULT 0 CHECK (cloud_allowed IN (0, 1)),
    -- Each collection records its own embedder.
    embedding_model TEXT,
    embedding_dim   INTEGER,
    created_at      TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) STRICT;

CREATE TABLE sources (
    id            INTEGER PRIMARY KEY,
    collection_id INTEGER NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
    path          TEXT    NOT NULL,
    kind          TEXT    NOT NULL CHECK (kind IN ('file', 'folder')),
    include_globs TEXT,
    exclude_globs TEXT,
    added_at      TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (collection_id, path)
) STRICT;

CREATE INDEX sources_collection ON sources (collection_id);
