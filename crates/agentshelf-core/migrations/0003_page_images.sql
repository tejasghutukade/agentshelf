-- Distinguish blank pages from image-only pages (scans) among pages without a
-- text layer. Only image pages need OCR.
ALTER TABLE pages ADD COLUMN has_images INTEGER NOT NULL DEFAULT 0;
-- documents.pages_without_text now counts image-only pages (the ones OCR can
-- recover); blank pages are counted separately.
ALTER TABLE documents ADD COLUMN blank_pages INTEGER;
