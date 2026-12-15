//! agentshelf desktop shell.
//!
//! Hosts the engine and exposes it to the UI as Tauri commands. Indexing runs
//! on a background thread with its own database connection (SQLite WAL lets
//! the UI keep reading meanwhile) and reports progress through events:
//! `sync-item` for each file, `sync-done` at the end. Linked folders are
//! watched and re-synced when files change.
//!
//! The UI must never freeze. Rules for this file:
//! - Every command is `#[tauri::command(async)]`: plain commands run on the
//!   main (UI) thread.
//! - Commands borrow an engine from a pool, never one shared behind a mutex,
//!   so a slow call (or an agent's call over MCP) doesn't block the others.
//! - Long jobs (indexing, embedding, OCR, downloads) run on their own threads
//!   with their own connections and report through events.
//! - File bytes for the viewer are served by the `shelfdoc://` protocol on a
//!   worker thread, by range.

mod docfile;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use agentshelf_core::autoindex::{self, AutoIndexer, SyncSummary};
use agentshelf_core::engine::DEFAULT_COLLECTION;
use agentshelf_core::ingest::{Collection, CollectionSummary, DocumentInfo, SourceInfo, SyncItem};
use agentshelf_core::read::{
    Citation, GrepRequest, GrepResponse, OutlineResponse, PageInfo, ReadRequest, ReadResponse, ReadTarget,
    VerifyRequest, VerifyResponse,
};
use agentshelf_core::search::{SearchMode, SearchRequest, SearchResponse};
use agentshelf_core::vectors::DocumentEmbeddingStats;
use agentshelf_core::{AppPaths, Engine, EnginePool, PooledEngine, StorageInfo};
use agentshelf_mcp::http::{self, CancellationToken, HttpEndpoint};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    ocr_running: AtomicBool,
    stop_ocr: AtomicBool,
    embedding: AtomicBool,
    stop_embedding: AtomicBool,
    reranker_downloading: AtomicBool,
    /// Engines (one SQLite connection each) shared with the MCP endpoint, so
    /// agents and the UI see the same library and a slow call by one doesn't
    /// hold up the other.
    engine: Arc<EnginePool>,
    mcp: Mutex<McpState>,
    paths: AppPaths,
    /// Watches linked files and re-indexes them (set up when the app starts).
    indexer: Mutex<Option<AutoIndexer>>,
}

#[derive(Default)]
struct McpState {
    endpoint: Option<HttpEndpoint>,
    error: Option<String>,
}

/// How agents can connect, for the "Connect an agent" screen.
#[derive(Serialize)]
struct McpInfo {
    /// Streamable HTTP endpoint served by this app (while it runs).
    http: Option<HttpEndpoint>,
    http_error: Option<String>,
    /// Path of the stdio server binary (works without the app running).
    stdio_command: Option<String>,
}

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl AppState {
    fn engine(&self) -> CmdResult<PooledEngine<'_>> {
        Ok(self.engine.get())
    }
}

#[derive(Serialize)]
struct Status {
    version: &'static str,
    pdf_support: bool,
    storage: StorageInfo,
}

#[tauri::command(async)]
fn status(state: State<'_, AppState>) -> CmdResult<Status> {
    let engine = state.engine()?;
    Ok(Status {
        version: agentshelf_core::VERSION,
        pdf_support: engine.pdf_support(),
        storage: engine.storage_info().map_err(err)?,
    })
}

// ---------------------------------------------------------------- semantic search

#[derive(Serialize)]
struct EmbeddingStatus {
    model_id: &'static str,
    model: &'static str,
    model_mb: u64,
    downloaded: bool,
    runtime_found: bool,
    embedded: i64,
    total: i64,
    running: bool,
    /// Progress per document, for the Meaning popover.
    documents: Vec<DocumentEmbeddingStats>,
}

#[derive(Serialize, Clone)]
struct EmbedEvent {
    /// "downloading" | "embedding" | "done" | "error"
    phase: &'static str,
    done: i64,
    remaining: i64,
    percent: Option<u64>,
    error: Option<String>,
}

#[tauri::command(async)]
fn embedding_status(state: State<'_, AppState>) -> CmdResult<EmbeddingStatus> {
    let engine = state.engine()?;
    let spec = agentshelf_infer::models::configured_embedder(&engine);
    let stats = engine.embedding_stats_for(spec.id).map_err(err)?;
    let documents = engine.embedding_stats_by_document(spec.id).map_err(err)?;
    let (embedded, total) = (stats.embedded_chunks, stats.total_chunks);
    Ok(EmbeddingStatus {
        model_id: spec.id,
        model: spec.name,
        model_mb: spec.size_bytes / 1_000_000,
        downloaded: spec.is_downloaded(&state.paths.models_dir()),
        runtime_found: agentshelf_infer::llama::find_binary().is_some(),
        embedded,
        total,
        running: state.embedding.load(Ordering::SeqCst),
        documents,
    })
}

/// Download the embedding model if needed, then embed chunks without vectors
/// on a background thread. Resumable: stopping keeps finished batches.
#[tauri::command(async)]
fn embed_now(app: AppHandle, state: State<'_, AppState>) {
    start_embedding(app, &state, None);
}

/// Embed in the background: every chunk without a vector, or (`Some`) only
/// those of the given documents, without downloading anything.
fn start_embedding(app: AppHandle, state: &AppState, only: Option<Vec<i64>>) {
    if state.embedding.swap(true, Ordering::SeqCst) {
        return;
    }
    state.stop_embedding.store(false, Ordering::SeqCst);
    let paths = state.paths.clone();
    std::thread::spawn(move || {
        let event = |phase, done, remaining, percent, error| {
            let _ = app.emit(
                "embed-progress",
                EmbedEvent {
                    phase,
                    done,
                    remaining,
                    percent,
                    error,
                },
            );
        };
        let result = (|| -> Result<(), String> {
            let mut engine = Engine::open(&paths).map_err(err)?;
            let spec = agentshelf_infer::models::configured_embedder(&engine);
            if only.is_none() {
                agentshelf_infer::download::ensure_model(spec, &paths.models_dir(), &mut |done, total| {
                    event("downloading", 0, 0, Some(done * 100 / total.max(1)), None);
                })
                .map_err(err)?;
            }
            engine.set_models(Some(agentshelf_infer::models::embedder_for(spec, &paths)?), None, 20);
            let stop = app.state::<AppState>();
            let documents: Vec<Option<i64>> = match &only {
                Some(ids) => ids.iter().copied().map(Some).collect(),
                None => vec![None],
            };
            for document_id in documents {
                engine
                    .embed_pending(
                        None,
                        document_id,
                        8,
                        &mut |p| event("embedding", p.done, p.remaining, None, None),
                        &|| stop.stop_embedding.load(Ordering::SeqCst),
                    )
                    .map_err(err)?;
            }
            Ok(())
        })();
        let state = app.state::<AppState>();
        // Give the app's own engine (and the MCP endpoint) the model.
        agentshelf_infer::models::attach(&mut state.engine.get(), &paths);
        state.embedding.store(false, Ordering::SeqCst);
        match result {
            Ok(()) => event("done", 0, 0, None, None),
            Err(e) => event("error", 0, 0, None, Some(e)),
        }
    });
}

#[tauri::command(async)]
fn stop_embedding(state: State<'_, AppState>) {
    state.stop_embedding.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------- OCR

#[derive(Serialize)]
struct OcrStatus {
    model: &'static str,
    model_mb: u64,
    downloaded: bool,
    runtime_found: bool,
    pending_pages: usize,
    running: bool,
}

#[derive(Serialize, Clone)]
struct OcrEvent {
    /// "downloading" | "reading" | "done" | "error"
    phase: &'static str,
    pages_done: usize,
    pages_remaining: usize,
    percent: Option<u64>,
    error: Option<String>,
}

#[tauri::command(async)]
fn ocr_status(state: State<'_, AppState>) -> CmdResult<OcrStatus> {
    let engine = state.engine()?;
    let spec = agentshelf_infer::models::ocr_spec();
    Ok(OcrStatus {
        model: spec.name,
        model_mb: spec.total_bytes() / 1_000_000,
        downloaded: spec.is_downloaded(&state.paths.models_dir()),
        runtime_found: agentshelf_infer::llama::find_binary().is_some(),
        pending_pages: engine.ocr_pending(None).map_err(err)?.len(),
        running: state.ocr_running.load(Ordering::SeqCst),
    })
}

/// Download the OCR model if needed, then read scanned pages (of one document,
/// or all) in the background. Each page is saved as it is read; pausing loses
/// nothing.
#[tauri::command(async)]
fn ocr_now(app: AppHandle, state: State<'_, AppState>, document_id: Option<i64>) {
    if state.ocr_running.swap(true, Ordering::SeqCst) {
        return;
    }
    state.stop_ocr.store(false, Ordering::SeqCst);
    let paths = state.paths.clone();
    std::thread::spawn(move || {
        let event = |phase, pages_done, pages_remaining, percent, error| {
            let _ = app.emit(
                "ocr-progress",
                OcrEvent {
                    phase,
                    pages_done,
                    pages_remaining,
                    percent,
                    error,
                },
            );
        };
        let result = (|| -> Result<(), String> {
            let engine = Engine::open(&paths).map_err(err)?;
            let spec = agentshelf_infer::models::ocr_spec();
            agentshelf_infer::download::ensure_model(spec, &paths.models_dir(), &mut |done, total| {
                event("downloading", 0, 0, Some(done * 100 / total.max(1)), None);
            })
            .map_err(err)?;
            let ocr = agentshelf_infer::models::ocr_for(&paths)
                .ok_or_else(|| "the OCR model or the llama.cpp runtime is missing".to_string())?;
            let stop = app.state::<AppState>();
            engine
                .run_ocr(
                    ocr.as_ref(),
                    document_id,
                    &mut |p, _| event("reading", p.pages_done, p.pages_remaining, None, None),
                    &|| stop.stop_ocr.load(Ordering::SeqCst),
                )
                .map_err(err)?;
            Ok(())
        })();
        let state = app.state::<AppState>();
        state.ocr_running.store(false, Ordering::SeqCst);
        match result {
            Ok(()) => event("done", 0, 0, None, None),
            Err(e) => event("error", 0, 0, None, Some(e)),
        }
    });
}

#[tauri::command(async)]
fn stop_ocr(state: State<'_, AppState>) {
    state.stop_ocr.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------- agents (MCP)

#[tauri::command(async)]
fn mcp_info(state: State<'_, AppState>) -> CmdResult<McpInfo> {
    let mcp = state.mcp.lock().map_err(|_| "lock poisoned".to_string())?;
    Ok(McpInfo {
        http: mcp.endpoint.clone(),
        http_error: mcp.error.clone(),
        stdio_command: stdio_binary().map(|p| p.to_string_lossy().into_owned()),
    })
}

/// The `agentshelf-mcp` binary: next to the app's executable in a packaged
/// build, or the workspace's release build in development.
fn stdio_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "agentshelf-mcp.exe"
    } else {
        "agentshelf-mcp"
    };
    let beside = std::env::current_exe().ok()?.parent()?.join(name);
    if beside.is_file() {
        return Some(beside);
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/release")
        .join(name);
    dev.is_file().then(|| std::fs::canonicalize(&dev).unwrap_or(dev))
}

// ---------------------------------------------------------------- settings

#[derive(Serialize)]
struct ModelChoice {
    id: &'static str,
    name: &'static str,
    size_mb: u64,
    downloaded: bool,
    /// The lightest hardware class it is meant for.
    min_profile: agentshelf_infer::registry::Profile,
    selected: bool,
}

#[derive(Serialize)]
struct Settings {
    embedders: Vec<ModelChoice>,
    reranking: bool,
    reranker: ModelChoice,
    reranker_downloading: bool,
    profile: agentshelf_infer::registry::Profile,
    runtime_found: bool,
    data_folder: String,
    models_folder: String,
}

#[tauri::command(async)]
fn settings(state: State<'_, AppState>) -> CmdResult<Settings> {
    use agentshelf_infer::models;
    let engine = state.engine()?;
    let dir = state.paths.models_dir();
    let current = models::configured_embedder(&engine).id;
    let configured_rerank = models::configured_reranker(&engine);
    let rerank = configured_rerank.unwrap_or(models::reranker_spec());
    let choice = |m: &'static agentshelf_infer::registry::ModelSpec, selected: bool| ModelChoice {
        id: m.id,
        name: m.name,
        size_mb: m.total_bytes() / 1_000_000,
        downloaded: m.is_downloaded(&dir),
        min_profile: m.min_profile,
        selected,
    };
    let reranking = configured_rerank.is_some();
    Ok(Settings {
        embedders: models::embedders().map(|m| choice(m, m.id == current)).collect(),
        reranking,
        reranker: choice(rerank, reranking),
        reranker_downloading: state.reranker_downloading.load(Ordering::SeqCst),
        profile: agentshelf_infer::registry::detect_profile(),
        runtime_found: agentshelf_infer::llama::find_binary().is_some(),
        data_folder: state.paths.root().to_string_lossy().into_owned(),
        models_folder: dir.to_string_lossy().into_owned(),
    })
}

/// Choose the embedding model. Its vectors are computed with "Turn on" /
/// embed_now; vectors from other models are kept.
#[tauri::command(async)]
fn set_embedding_model(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    if state.embedding.load(Ordering::SeqCst) {
        return Err("pause search by meaning before switching models".into());
    }
    let mut engine = state.engine()?;
    agentshelf_infer::models::set_embedding_model(&engine, &id)?;
    agentshelf_infer::models::attach(&mut engine, &state.paths);
    Ok(())
}

#[derive(Serialize, Clone)]
struct ModelDownloadEvent {
    model: &'static str,
    /// "downloading" | "done" | "error"
    phase: &'static str,
    percent: Option<u64>,
    error: Option<String>,
}

/// Turn reranking on or off (off by default). Turning it on downloads the
/// reranker in the background if needed (`model-download` events).
#[tauri::command(async)]
fn set_reranking(app: AppHandle, state: State<'_, AppState>, on: bool) -> CmdResult<()> {
    {
        let mut engine = state.engine()?;
        agentshelf_infer::models::set_reranking(&engine, on).map_err(err)?;
        agentshelf_infer::models::attach(&mut engine, &state.paths);
    }
    let spec = agentshelf_infer::models::reranker_spec();
    if !on || spec.is_downloaded(&state.paths.models_dir()) || state.reranker_downloading.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let paths = state.paths.clone();
    std::thread::spawn(move || {
        let event = |phase, percent, error| {
            let _ = app.emit(
                "model-download",
                ModelDownloadEvent {
                    model: spec.id,
                    phase,
                    percent,
                    error,
                },
            );
        };
        let result = agentshelf_infer::download::ensure_model(spec, &paths.models_dir(), &mut |done, total| {
            event("downloading", Some(done * 100 / total.max(1)), None);
        });
        let state = app.state::<AppState>();
        state.reranker_downloading.store(false, Ordering::SeqCst);
        agentshelf_infer::models::attach(&mut state.engine.get(), &paths);
        match result {
            Ok(_) => event("done", None, None),
            Err(e) => event("error", None, Some(e.to_string())),
        }
    });
    Ok(())
}

// ---------------------------------------------------------------- storage

/// A file in the models folder, with what it is and whether it may be removed.
#[derive(Serialize)]
struct ModelFile {
    name: String,
    bytes: u64,
    /// The registry's name for the model the file belongs to, if any.
    model: Option<&'static str>,
    in_use: bool,
    /// Why the file is kept, or what removing it means.
    note: &'static str,
}

#[derive(Serialize)]
struct StorageView {
    usage: agentshelf_core::storage::StorageUsage,
    models: Vec<ModelFile>,
}

/// What a models-folder file is for, and whether it is needed now.
fn classify_model_file(state: &AppState, engine: &Engine, name: &str) -> (Option<&'static str>, bool, &'static str) {
    use agentshelf_infer::{models, registry};
    let spec = registry::MODELS
        .iter()
        .find(|m| m.file == name || m.mmproj.is_some_and(|p| p.file == name));
    let Some(spec) = spec else {
        return (None, false, "Not used by this version of agentshelf");
    };
    let embedder = models::configured_embedder(engine);
    let reranker = models::configured_reranker(engine);
    if spec.id == embedder.id {
        (Some(spec.name), true, "Embedding model in use")
    } else if reranker.is_some_and(|r| r.id == spec.id) {
        (Some(spec.name), true, "Reranking is on")
    } else if spec.id == models::ocr_spec().id {
        let busy = state.ocr_running.load(Ordering::SeqCst);
        (
            Some(spec.name),
            busy,
            if busy {
                "Reading scanned pages now"
            } else {
                "Downloaded again when scanned pages need reading"
            },
        )
    } else {
        (
            Some(spec.name),
            false,
            "Not selected: downloaded again if you choose it",
        )
    }
}

/// Disk space used by the data folder: the index database (by part), models,
/// logs, and each library's estimated share.
#[tauri::command(async)]
fn storage_usage(state: State<'_, AppState>) -> CmdResult<StorageView> {
    let engine = state.engine()?;
    let usage = engine.storage_usage(&state.paths).map_err(err)?;
    let models = usage
        .models
        .iter()
        .map(|f| {
            let (model, in_use, note) = classify_model_file(&state, &engine, &f.name);
            ModelFile {
                name: f.name.clone(),
                bytes: f.bytes,
                model,
                in_use,
                note,
            }
        })
        .collect();
    Ok(StorageView { usage, models })
}

/// Delete a file from the models folder that is not in use.
#[tauri::command(async)]
fn remove_model_file(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    let plain = !name.is_empty()
        && std::path::Path::new(&name)
            .file_name()
            .is_some_and(|f| f == name.as_str())
        && !name.starts_with('.');
    if !plain {
        return Err(format!("'{name}' is not a file in the models folder"));
    }
    let path = state.paths.models_dir().join(&name);
    {
        let engine = state.engine()?;
        let (_, in_use, note) = classify_model_file(&state, &engine, &name);
        if in_use {
            return Err(format!("{name} is in use ({note})"));
        }
    }
    let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("{name}: {e}"))?;
    if meta.is_dir() {
        std::fs::remove_dir_all(&path)
    } else {
        std::fs::remove_file(&path)
    }
    .map_err(|e| format!("removing {name}: {e}"))?;
    agentshelf_infer::models::attach(&mut state.engine.get(), &state.paths);
    Ok(())
}

// ---------------------------------------------------------------- collections

#[tauri::command(async)]
fn list_collections(state: State<'_, AppState>) -> CmdResult<Vec<CollectionSummary>> {
    let engine = state.engine()?;
    // There is always at least one library to add files to.
    engine.ensure_collection(DEFAULT_COLLECTION).map_err(err)?;
    engine.collection_summaries().map_err(err)
}

#[tauri::command(async)]
fn create_collection(state: State<'_, AppState>, name: String) -> CmdResult<Collection> {
    state.engine()?.create_collection(&name).map_err(err)
}

#[tauri::command(async)]
fn rename_collection(state: State<'_, AppState>, id: i64, name: String) -> CmdResult<Collection> {
    state.engine()?.rename_collection(id, &name).map_err(err)
}

/// Delete a library: its links and index go, the files stay.
#[tauri::command(async)]
fn delete_collection(app: AppHandle, state: State<'_, AppState>, id: i64) -> CmdResult<bool> {
    let deleted = state.engine()?.delete_collection(id).map_err(err)?;
    rewatch(&app);
    Ok(deleted)
}

fn collection_or_default(engine: &Engine, collection_id: Option<i64>) -> CmdResult<i64> {
    match collection_id {
        Some(id) => Ok(id),
        None => Ok(engine.ensure_collection(DEFAULT_COLLECTION).map_err(err)?.id),
    }
}

// ---------------------------------------------------------------- documents and sources

#[tauri::command(async)]
fn list_documents(state: State<'_, AppState>, collection_id: Option<i64>) -> CmdResult<Vec<DocumentInfo>> {
    state.engine()?.documents(collection_id).map_err(err)
}

/// Sources of one library, or of all libraries.
#[tauri::command(async)]
fn list_sources(state: State<'_, AppState>, collection_id: Option<i64>) -> CmdResult<Vec<SourceInfo>> {
    let engine = state.engine()?;
    all_sources(&engine, collection_id)
}

fn all_sources(engine: &Engine, collection_id: Option<i64>) -> CmdResult<Vec<SourceInfo>> {
    let ids: Vec<i64> = match collection_id {
        Some(id) => vec![id],
        None => engine.collections().map_err(err)?.into_iter().map(|c| c.id).collect(),
    };
    let mut out = Vec::new();
    for id in ids {
        out.extend(engine.sources(id).map_err(err)?);
    }
    Ok(out)
}

/// Link files/folders (no copies) into a library and start indexing.
#[tauri::command(async)]
fn add_paths(state: State<'_, AppState>, paths: Vec<String>, collection_id: Option<i64>) -> CmdResult<Vec<SourceInfo>> {
    let linked = {
        let engine = state.engine()?;
        let c = collection_or_default(&engine, collection_id)?;
        let mut linked = Vec::new();
        let mut errors = Vec::new();
        for p in &paths {
            match engine.add_source(c, Path::new(p)) {
                Ok(s) => linked.push(s),
                Err(e) => errors.push(e.to_string()),
            }
        }
        if linked.is_empty() && !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        linked
    };
    start_sync(&state);
    Ok(linked)
}

/// Re-scan all sources (new, changed and missing files).
#[tauri::command(async)]
fn resync(state: State<'_, AppState>) {
    start_sync(&state);
}

#[tauri::command(async)]
fn remove_source(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    collection_id: Option<i64>,
) -> CmdResult<bool> {
    let removed = {
        let engine = state.engine()?;
        let c = collection_or_default(&engine, collection_id)?;
        engine.remove_source(c, Path::new(&path)).map_err(err)?
    };
    rewatch(&app);
    Ok(removed)
}

#[tauri::command(async)]
fn document_pages(state: State<'_, AppState>, document_id: i64) -> CmdResult<Vec<PageInfo>> {
    state.engine()?.pages(document_id).map_err(err)
}

#[tauri::command(async)]
fn citation(state: State<'_, AppState>, document_id: i64, start: u64, end: u64) -> CmdResult<Citation> {
    state.engine()?.citation(document_id, start, end).map_err(err)
}

// ---------------------------------------------------------------- retrieval

#[tauri::command(async)]
fn search(
    state: State<'_, AppState>,
    query: String,
    mode: SearchMode,
    collection_id: Option<i64>,
    document_id: Option<i64>,
    limit: Option<usize>,
) -> CmdResult<SearchResponse> {
    state
        .engine()?
        .search(&SearchRequest {
            query,
            collection_id,
            document_id,
            mode,
            limit: limit.unwrap_or(20),
        })
        .map_err(err)
}

#[tauri::command(async)]
fn outline(state: State<'_, AppState>, document_id: i64) -> CmdResult<OutlineResponse> {
    state.engine()?.outline(document_id).map_err(err)
}

#[tauri::command(async)]
fn read(
    state: State<'_, AppState>,
    target: ReadTarget,
    context_bytes: Option<u64>,
    max_bytes: Option<u64>,
) -> CmdResult<ReadResponse> {
    state
        .engine()?
        .read(&ReadRequest {
            target,
            context_bytes: context_bytes.unwrap_or(0),
            max_bytes: max_bytes.unwrap_or(40_000),
        })
        .map_err(err)
}

#[tauri::command(async)]
fn grep(
    state: State<'_, AppState>,
    pattern: String,
    ignore_case: bool,
    literal: bool,
    collection_id: Option<i64>,
    document_id: Option<i64>,
) -> CmdResult<GrepResponse> {
    state
        .engine()?
        .grep(&GrepRequest {
            pattern,
            literal,
            ignore_case,
            collection_id,
            document_id,
            context_lines: 1,
            max_matches: 500,
        })
        .map_err(err)
}

#[tauri::command(async)]
fn verify(
    state: State<'_, AppState>,
    quote: String,
    collection_id: Option<i64>,
    document_id: Option<i64>,
) -> CmdResult<VerifyResponse> {
    state
        .engine()?
        .verify_quote(&VerifyRequest {
            quote,
            collection_id,
            document_id,
            max_locations: 10,
        })
        .map_err(err)
}

// ---------------------------------------------------------------- sync and watching

/// Ask the indexer to sync soon (new, changed and missing files).
fn start_sync(state: &AppState) {
    if let Ok(slot) = state.indexer.lock()
        && let Some(indexer) = slot.as_ref()
    {
        indexer.request_sync();
    }
}

/// The watch list is refreshed before each sync, so a changed set of
/// sources is picked up by syncing.
fn rewatch(app: &AppHandle) {
    start_sync(&app.state::<AppState>());
}

/// Bridges the indexer to the UI: progress events, and embedding of changed
/// documents when semantic search is installed.
struct UiHooks(AppHandle);

impl autoindex::Hooks for UiHooks {
    fn item(&self, item: &SyncItem) {
        let _ = self.0.emit("sync-item", item);
    }

    fn done(&self, _engine: &Engine, summary: &SyncSummary) {
        let _ = self.0.emit("sync-done", summary);
        if summary.changed_documents.is_empty() {
            return;
        }
        let state = self.0.state::<AppState>();
        let installed = state.engine.embedder().is_some();
        if installed {
            start_embedding(self.0.clone(), &state, Some(summary.changed_documents.clone()));
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("AGENTSHELF_LOG"))
        .init();

    let paths = AppPaths::discover().expect("no app data folder");
    let engine =
        EnginePool::open(&paths, agentshelf_core::pool::DEFAULT_SIZE).expect("failed to open the agentshelf database");
    // Semantic search when the embedding model and runtime are installed.
    let models = agentshelf_infer::models::attach(&mut engine.get(), &paths);
    tracing::info!(embedder = ?models.embedder, reranker = ?models.reranker, "models attached");
    tracing::debug!(path = %paths.root().display(), "engine ready");

    let mcp_engine = engine.clone();
    let mcp_dir = paths.root().to_path_buf();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .register_asynchronous_uri_scheme_protocol("shelfdoc", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            let range = request
                .headers()
                .get(tauri::http::header::RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let preflight = request.method() == tauri::http::Method::OPTIONS;
            let id = request.uri().path().trim_matches('/').parse::<i64>();
            std::thread::spawn(move || {
                use tauri::http::StatusCode;
                let response = match (preflight, id) {
                    (true, _) => docfile::preflight(),
                    (_, Err(_)) => docfile::error(StatusCode::BAD_REQUEST, "expected a document id"),
                    (_, Ok(id)) => {
                        let state = app.state::<AppState>();
                        let found = state
                            .engine()
                            .map_err(|e| e.to_string())
                            .and_then(|e| e.document_file(id).map_err(|e| e.to_string()));
                        match found {
                            Ok((path, kind)) if kind == "pdf" => docfile::serve(&path, range.as_deref()),
                            Ok(_) => docfile::error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "only PDFs are served"),
                            Err(_) => docfile::error(StatusCode::NOT_FOUND, "unknown document"),
                        }
                    }
                };
                responder.respond(response);
            });
        })
        .manage(AppState {
            engine,
            mcp: Mutex::new(McpState::default()),
            paths,
            ocr_running: AtomicBool::new(false),
            stop_ocr: AtomicBool::new(false),
            embedding: AtomicBool::new(false),
            stop_embedding: AtomicBool::new(false),
            reranker_downloading: AtomicBool::new(false),
            indexer: Mutex::new(None),
        })
        .setup(move |app| {
            // Watch linked folders, and catch up on changes made while the
            // app was closed (unchanged files are skipped by size and mtime).
            let handle = app.handle().clone();
            let indexer = AutoIndexer::start(
                handle.state::<AppState>().paths.clone(),
                autoindex::Options::default(),
                UiHooks(handle.clone()),
            );
            if let Ok(mut slot) = handle.state::<AppState>().indexer.lock() {
                *slot = Some(indexer);
            }

            // Serve MCP over Streamable HTTP for as long as the app runs.
            tauri::async_runtime::spawn(async move {
                let result = async {
                    let token = http::load_or_create_token(&mcp_dir)?;
                    let (endpoint, _task) =
                        http::serve(mcp_engine, http::DEFAULT_PORT, token, CancellationToken::new()).await?;
                    http::write_discovery_file(&mcp_dir, &endpoint)?;
                    std::io::Result::Ok(endpoint)
                }
                .await;
                let state = handle.state::<AppState>();
                let mut mcp = state.mcp.lock().expect("mcp state");
                match result {
                    Ok(endpoint) => mcp.endpoint = Some(endpoint),
                    Err(e) => {
                        tracing::error!("MCP endpoint failed to start: {e}");
                        mcp.error = Some(e.to_string());
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            settings,
            set_embedding_model,
            set_reranking,
            list_collections,
            create_collection,
            rename_collection,
            delete_collection,
            list_documents,
            list_sources,
            add_paths,
            resync,
            remove_source,
            document_pages,
            citation,
            search,
            outline,
            read,
            grep,
            verify,
            mcp_info,
            ocr_status,
            ocr_now,
            stop_ocr,
            embedding_status,
            embed_now,
            stop_embedding,
            storage_usage,
            remove_model_file
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_, event| {
            // Quitting ends the process without dropping the engines that own
            // the model servers: stop them here so none outlives the app.
            if let tauri::RunEvent::Exit = event {
                agentshelf_infer::llama::shutdown_all();
            }
        });
}

#[cfg(test)]
mod main_thread_rules {
    /// A command without `(async)` runs on the main thread and can freeze the
    /// window; every command must be `#[tauri::command(async)]`.
    #[test]
    fn no_command_runs_on_the_main_thread() {
        let source = include_str!("lib.rs");
        let plain = concat!("#[tauri::", "command]");
        assert!(!source.contains(plain), "use #[tauri::command(async)]");
        let shared = concat!("Mutex<", "Engine>");
        assert!(!source.contains(shared), "borrow engines from the pool instead");
    }
}
