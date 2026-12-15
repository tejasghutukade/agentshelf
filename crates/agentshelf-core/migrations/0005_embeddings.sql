-- M3: which chunks have a vector, and from which model. The vectors
-- themselves live in sqlite-vec tables named vec_d<dim> (created on demand,
-- one per embedding dimension; rowid = chunks.id).
CREATE TABLE chunk_embeddings (
    chunk_id INTEGER PRIMARY KEY REFERENCES chunks (id) ON DELETE CASCADE,
    model    TEXT    NOT NULL
) STRICT;

CREATE INDEX chunk_embeddings_model ON chunk_embeddings (model);
