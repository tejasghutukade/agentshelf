//! The engine facade used by the CLI, the MCP server and the desktop app.

use std::path::Path;
use std::sync::Arc;

use crate::db::{Database, StorageInfo};
use crate::error::{Error, Result};
use crate::inference::{Embedder, Reranker};
use crate::ingest::{self, Collection, CollectionSummary, DocumentInfo, SourceInfo, SyncItem, SyncReport};
use crate::ocr::{self, OcrEngine, OcrPending, OcrProgress};
use crate::paths::AppPaths;
use crate::read::{
    self, Citation, GrepRequest, GrepResponse, OutlineResponse, PageInfo, ReadRequest, ReadResponse, VerifyRequest,
    VerifyResponse,
};
use crate::search::{self, Models, SearchRequest, SearchResponse};
use crate::vectors::{self, DocumentEmbeddingStats, EmbedProgress, EmbeddingStats};

/// Name of the collection used when none is given.
pub const DEFAULT_COLLECTION: &str = "default";

pub struct Engine {
    db: Database,
    /// Serializes syncs across threads and processes (app, MCP servers, CLI).
    sync_lock: Option<std::path::PathBuf>,
    embedder: Option<Arc<dyn Embedder>>,
    reranker: Option<Arc<dyn Reranker>>,
    rerank_depth: usize,
    tuning: crate::search::Tuning,
}

impl Engine {
    /// Open the engine in the given data folder (created if needed).
    pub fn open(paths: &AppPaths) -> Result<Self> {
        paths.ensure()?;
        let mut engine = Self::from_database(Database::open(paths.database())?);
        engine.sync_lock = Some(paths.root().join("sync.lock"));
        Ok(engine)
    }

    pub fn from_database(db: Database) -> Self {
        Self {
            db,
            sync_lock: None,
            embedder: None,
            reranker: None,
            rerank_depth: 20,
            tuning: Default::default(),
        }
    }

    /// Use these models for search (semantic candidates / reranking).
    pub fn set_models(
        &mut self,
        embedder: Option<Arc<dyn Embedder>>,
        reranker: Option<Arc<dyn Reranker>>,
        rerank_depth: usize,
    ) {
        self.embedder = embedder;
        self.reranker = reranker;
        self.rerank_depth = rerank_depth.max(1);
    }

    pub fn reranker(&self) -> Option<&Arc<dyn Reranker>> {
        self.reranker.as_ref()
    }

    /// How hybrid search combines its candidates (see [`crate::search::Tuning`]).
    pub fn set_tuning(&mut self, tuning: crate::search::Tuning) {
        self.tuning = tuning;
    }

    pub fn tuning(&self) -> crate::search::Tuning {
        self.tuning
    }

    pub fn rerank_depth(&self) -> usize {
        self.rerank_depth
    }

    pub fn embedder(&self) -> Option<&Arc<dyn Embedder>> {
        self.embedder.as_ref()
    }

    /// Embed chunks that lack a vector, resumably. See [`vectors::embed_pending`].
    pub fn embed_pending(
        &self,
        collection_id: Option<i64>,
        document_id: Option<i64>,
        batch: usize,
        progress: &mut dyn FnMut(EmbedProgress),
        should_stop: &dyn Fn() -> bool,
    ) -> Result<EmbedProgress> {
        let embedder = self
            .embedder
            .as_ref()
            .ok_or_else(|| Error::InvalidInput("no embedding model is configured".into()))?;
        vectors::embed_pending(
            self.db.connection(),
            embedder.as_ref(),
            collection_id,
            document_id,
            batch,
            progress,
            should_stop,
        )
    }

    /// Embedding progress for a given model, whether or not it is attached.
    pub fn embedding_stats_for(&self, model: &str) -> Result<EmbeddingStats> {
        vectors::stats(self.db.connection(), Some(model))
    }

    /// Per-document embedding progress for a model.
    pub fn embedding_stats_by_document(&self, model: &str) -> Result<Vec<DocumentEmbeddingStats>> {
        vectors::stats_by_document(self.db.connection(), model)
    }

    /// Scanned pages that have not been read yet.
    pub fn ocr_pending(&self, document_id: Option<i64>) -> Result<Vec<OcrPending>> {
        ocr::pending(self.db.connection(), document_id)
    }

    /// Read pending scanned pages with `engine` and re-index their documents.
    pub fn run_ocr(
        &self,
        engine: &dyn OcrEngine,
        document_id: Option<i64>,
        progress: &mut dyn FnMut(OcrProgress, &OcrPending),
        should_stop: &dyn Fn() -> bool,
    ) -> Result<OcrProgress> {
        ocr::run(self.db.connection(), engine, document_id, progress, should_stop)
    }

    pub fn embedding_stats(&self) -> Result<EmbeddingStats> {
        vectors::stats(self.db.connection(), self.embedder.as_ref().map(|e| e.model_id()))
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    pub fn storage_info(&self) -> Result<StorageInfo> {
        self.db.info()
    }

    /// Disk space used by the data folder `paths` points at (this engine's).
    pub fn storage_usage(&self, paths: &crate::AppPaths) -> Result<crate::storage::StorageUsage> {
        crate::storage::usage(self.db.connection(), paths)
    }

    /// Whether PDF parsing is available (PDFium found).
    pub fn pdf_support(&self) -> bool {
        crate::pdfium::available()
    }

    // -- collections and sources

    pub fn collections(&self) -> Result<Vec<Collection>> {
        ingest::collections(self.db.connection())
    }

    pub fn create_collection(&self, name: &str) -> Result<Collection> {
        ingest::create_collection(self.db.connection(), name)
    }

    pub fn ensure_collection(&self, name: &str) -> Result<Collection> {
        ingest::ensure_collection(self.db.connection(), name)
    }

    /// Look up a collection by name; error if it doesn't exist.
    pub fn collection(&self, name: &str) -> Result<Collection> {
        ingest::collection_by_name(self.db.connection(), name)?
            .ok_or_else(|| Error::NotFound(format!("collection '{name}'")))
    }

    /// Collections with their document, page and source counts.
    pub fn collection_summaries(&self) -> Result<Vec<CollectionSummary>> {
        ingest::collection_summaries(self.db.connection())
    }

    pub fn rename_collection(&self, id: i64, name: &str) -> Result<Collection> {
        ingest::rename_collection(self.db.connection(), id, name)
    }

    /// Delete a collection, its sources and its index (linked files are untouched).
    pub fn delete_collection(&self, id: i64) -> Result<bool> {
        ingest::delete_collection(self.db.connection(), id)
    }

    pub fn set_cloud_allowed(&self, id: i64, allowed: bool) -> Result<Collection> {
        ingest::set_cloud_allowed(self.db.connection(), id, allowed)
    }

    pub fn add_source(&self, collection_id: i64, path: &Path) -> Result<SourceInfo> {
        ingest::add_source(self.db.connection(), collection_id, path)
    }

    pub fn remove_source(&self, collection_id: i64, path: &Path) -> Result<bool> {
        ingest::remove_source(self.db.connection(), collection_id, path)
    }

    pub fn sources(&self, collection_id: i64) -> Result<Vec<SourceInfo>> {
        ingest::sources(self.db.connection(), collection_id)
    }

    pub fn documents(&self, collection_id: Option<i64>) -> Result<Vec<DocumentInfo>> {
        ingest::documents(self.db.connection(), collection_id)
    }

    /// Index new and changed files of a collection. Only one sync runs at a
    /// time per data folder, across processes; others wait for it.
    pub fn sync(&self, collection_id: i64, progress: &mut dyn FnMut(&SyncItem)) -> Result<SyncReport> {
        let _guard = match &self.sync_lock {
            Some(path) => {
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(path)
                    .map_err(|source| Error::Io {
                        path: path.clone(),
                        source,
                    })?;
                file.lock().map_err(|source| Error::Io {
                    path: path.clone(),
                    source,
                })?;
                Some(file) // unlocked when dropped
            }
            None => None,
        };
        ingest::sync(self.db.connection(), collection_id, progress)
    }

    // -- retrieval tools

    pub fn search(&self, req: &SearchRequest) -> Result<SearchResponse> {
        let models = Models {
            embedder: self.embedder.as_deref(),
            reranker: self.reranker.as_deref(),
            rerank_depth: self.rerank_depth,
            tuning: self.tuning,
        };
        search::search(self.db.connection(), req, models)
    }

    pub fn read(&self, req: &ReadRequest) -> Result<ReadResponse> {
        read::read(self.db.connection(), req)
    }

    pub fn outline(&self, document_id: i64) -> Result<OutlineResponse> {
        read::outline(self.db.connection(), document_id)
    }

    /// Every page of a document with its size and text provenance.
    pub fn pages(&self, document_id: i64) -> Result<Vec<PageInfo>> {
        read::pages(self.db.connection(), document_id)
    }

    /// Section path, pages, boxes and OCR provenance of a span.
    pub fn citation(&self, document_id: i64, start: u64, end: u64) -> Result<Citation> {
        read::citation(self.db.connection(), document_id, start, end)
    }

    /// The linked file behind a document (validated against its source).
    pub fn document_file(&self, document_id: i64) -> Result<(std::path::PathBuf, String)> {
        read::document_file(self.db.connection(), document_id)
    }

    pub fn grep(&self, req: &GrepRequest) -> Result<GrepResponse> {
        read::grep(self.db.connection(), req)
    }

    pub fn verify_quote(&self, req: &VerifyRequest) -> Result<VerifyResponse> {
        read::verify_quote(self.db.connection(), req)
    }
}
