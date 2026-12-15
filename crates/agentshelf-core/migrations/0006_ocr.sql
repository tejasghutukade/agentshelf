-- M6: OCR of scanned pages. The model's raw output is cached per page, so a
-- document can be re-indexed (offsets recomputed) without re-reading pages.
CREATE TABLE ocr_pages (
    document_id INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    page_no     INTEGER NOT NULL,
    model       TEXT    NOT NULL,
    raw         TEXT    NOT NULL,
    created_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (document_id, page_no)
) STRICT, WITHOUT ROWID;

-- Pages whose text came from OCR (so citations can say so).
ALTER TABLE pages ADD COLUMN ocr INTEGER NOT NULL DEFAULT 0;
