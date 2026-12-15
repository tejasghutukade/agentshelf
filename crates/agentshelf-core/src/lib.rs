//! agentshelf engine.
//!
//! Storage is one SQLite database (FTS5 + sqlite-vec) with versioned
//! migrations. Files are indexed in place: parsed into structured blocks,
//! chunked along their structure, and made searchable with precise `shelf://`
//! references back to the source.

pub mod autoindex;
pub mod chunk;
pub mod db;
pub mod engine;
pub mod error;
pub mod index;
pub mod inference;
pub mod ingest;
pub mod ocr;
pub mod parse;
pub mod paths;
pub mod pdfium;
pub mod pool;
pub mod read;
pub mod refs;
pub mod search;
pub mod storage;
pub mod vectors;

pub use db::{Database, StorageInfo};
pub use engine::Engine;
pub use error::{Error, Result};
pub use paths::AppPaths;
pub use pool::{EnginePool, PooledEngine};
pub use refs::Ref;

/// Engine version, reported by the CLI, the MCP server and the desktop app.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
