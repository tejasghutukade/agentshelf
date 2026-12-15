//! Local models: the registry, downloads, and llama.cpp sidecars that run
//! them. Everything runs on this computer.

pub mod download;
pub mod llama;
pub mod models;
pub mod registry;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Errors from running local models.
#[derive(Debug, thiserror::Error)]
pub enum InferError {
    #[error("no llama.cpp runtime found; run scripts/fetch-llama.sh or set AGENTSHELF_LLAMA_DIR")]
    NoRuntime,
    #[error("model server error: {0}")]
    Server(String),
    #[error("model request failed: {0}")]
    Http(String),
    #[error("download of {0} failed its checksum")]
    Checksum(String),
    #[error("I/O error at {0}: {1}")]
    Io(PathBuf, std::io::Error),
}

/// A job a model does in agentshelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Ocr,
    OcrVerifier,
    Embedder,
    Reranker,
    EntityExtractor,
    DecisionModel,
    /// Index-time enrichment only; never answers questions.
    EnrichmentLlm,
}
