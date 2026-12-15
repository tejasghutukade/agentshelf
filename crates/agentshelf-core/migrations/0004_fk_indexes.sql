-- Index foreign-key columns that are referenced on delete. Without these,
-- deleting a document's sections (on re-index or removal) scanned every
-- section and every chunk in the library once per deleted section.
CREATE INDEX sections_parent ON sections (parent_id);
CREATE INDEX chunks_section ON chunks (section_id);
