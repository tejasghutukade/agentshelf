//! Interfaces to the models agentshelf uses. Implementations (llama.cpp
//! sidecars, remote providers) live in `agentshelf-infer`; the engine only
//! sees these traits.

use crate::error::Result;

/// Turns text into vectors for semantic search.
pub trait Embedder: Send + Sync {
    /// Stable identifier recorded with every vector (e.g. `qwen3-embedding-0.6b-q8`).
    fn model_id(&self) -> &str;
    /// Vector dimension.
    fn dim(&self) -> usize;
    /// Embed passages (documents side). Output vectors are L2-normalized.
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
    /// Embed a search query (applies the model's query instruction/prefix).
    fn embed_query(&self, query: &str) -> Result<Vec<f32>>;
    /// Whether text is sent off this computer (a cloud provider). Remote
    /// embedders only see libraries that allow cloud models.
    fn is_remote(&self) -> bool {
        false
    }
    /// The fewest passages worth handing over per call (callers may send
    /// more). Remote models want large batches to keep requests few.
    fn batch_size(&self) -> usize {
        1
    }
}

/// Scores how well passages answer a query (cross-encoder).
pub trait Reranker: Send + Sync {
    fn model_id(&self) -> &str;
    /// One relevance score per document, same order; higher is better.
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f32>>;
    /// Whether passages are sent off this computer. A remote reranker only
    /// sees libraries that allow cloud models.
    fn is_remote(&self) -> bool {
        false
    }
}
