use std::path::PathBuf;

/// Errors produced by the agentshelf engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not determine a home directory for app data")]
    NoHomeDir,

    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("database value error: {0}")]
    SqlValue(#[from] rusqlite::types::FromSqlError),

    #[error("database migration failed: {0}")]
    Migration(#[from] rusqlite_migration::Error),

    #[error("required SQLite capability missing: {0}")]
    MissingCapability(&'static str),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("could not parse {path}: {message}")]
    Parse { path: PathBuf, message: String },

    #[error("{0}")]
    PdfiumUnavailable(String),

    #[error("model inference failed: {0}")]
    Inference(String),
}

pub type Result<T> = std::result::Result<T, Error>;
