//! Connecting the model registry to an engine.

use std::sync::Arc;

use agentshelf_core::inference::{Embedder, Reranker};
use agentshelf_core::{AppPaths, Engine};
use rusqlite::{Connection, OptionalExtension};

use crate::llama::{self, LlamaEmbedder, LlamaReranker};
use crate::registry::{self, ModelSpec, Profile};

const EMBEDDING_SETTING: &str = "embedding_model";
const RERANKER_SETTING: &str = "reranker_model";

fn setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

/// Remember a setting (`embedding_model` = a registry id).
pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

/// The embedding model in use: the user's choice, else the best one for this
/// machine (see `registry::default_embedder`). Every model runs locally.
pub fn configured_embedder(engine: &Engine) -> &'static ModelSpec {
    let conn = engine.database().connection();
    setting(conn, EMBEDDING_SETTING)
        .and_then(|id| registry::find(&id))
        .filter(|m| m.role == crate::Role::Embedder)
        .unwrap_or_else(|| registry::default_embedder(registry::detect_profile()))
}

/// The reranker in use, if the user turned reranking on (off by default: on
/// our evaluation suite the small local rerankers gained about nothing and
/// are slow on a CPU).
pub fn configured_reranker(engine: &Engine) -> Option<&'static ModelSpec> {
    setting(engine.database().connection(), RERANKER_SETTING)
        .and_then(|id| registry::find(&id))
        .filter(|m| m.role == crate::Role::Reranker)
}

/// Choose the embedding model by registry id. Vectors are kept per model, so
/// switching back later reuses what was embedded before.
pub fn set_embedding_model(engine: &Engine, id: &str) -> Result<&'static ModelSpec, String> {
    let spec = registry::find(id)
        .filter(|m| m.role == crate::Role::Embedder)
        .ok_or_else(|| format!("unknown embedding model '{id}'"))?;
    set_setting(engine.database().connection(), EMBEDDING_SETTING, spec.id).map_err(|e| e.to_string())?;
    Ok(spec)
}

/// The reranker offered when reranking is turned on.
pub fn reranker_spec() -> &'static ModelSpec {
    &registry::BGE_RERANKER_V2_M3
}

/// Turn reranking on (with [`reranker_spec`], downloaded on first use) or off.
pub fn set_reranking(engine: &Engine, on: bool) -> rusqlite::Result<()> {
    let conn = engine.database().connection();
    if on {
        set_setting(conn, RERANKER_SETTING, reranker_spec().id)
    } else {
        conn.execute("DELETE FROM settings WHERE key = ?1", [RERANKER_SETTING])
            .map(|_| ())
    }
}

/// Embedding models in the registry, for a settings screen.
pub fn embedders() -> impl Iterator<Item = &'static ModelSpec> {
    registry::MODELS.iter().filter(|m| m.role == crate::Role::Embedder)
}

/// Build the reranker for `spec` (its server starts on first use).
pub fn reranker_for(spec: &'static ModelSpec, paths: &AppPaths) -> Result<Arc<dyn Reranker>, String> {
    let log = paths.root().join("logs");
    let _ = std::fs::create_dir_all(&log);
    Ok(Arc::new(LlamaReranker::new(
        *spec,
        spec.path_in(&paths.models_dir()),
        Some(log.join(format!("{}.log", spec.id))),
    )))
}

/// The OCR model (one is registered).
pub fn ocr_spec() -> &'static ModelSpec {
    &registry::UNLIMITED_OCR
}

/// An OCR engine if the model files and the runtime are present.
pub fn ocr_for(paths: &AppPaths) -> Option<Arc<dyn agentshelf_core::ocr::OcrEngine>> {
    let spec = ocr_spec();
    let dir = paths.models_dir();
    if !spec.is_downloaded(&dir) || llama::find_binary().is_none() {
        return None;
    }
    let log = paths.root().join("logs");
    let _ = std::fs::create_dir_all(&log);
    Some(Arc::new(llama::LlamaOcr::new(
        *spec,
        spec.path_in(&dir),
        spec.mmproj_path_in(&dir)?,
        Some(log.join(format!("{}.log", spec.id))),
    )))
}

/// Build the embedder for `spec` (its server starts on first use).
pub fn embedder_for(spec: &'static ModelSpec, paths: &AppPaths) -> Result<Arc<dyn Embedder>, String> {
    let log = paths.root().join("logs");
    let _ = std::fs::create_dir_all(&log);
    Ok(Arc::new(LlamaEmbedder::new(
        *spec,
        spec.path_in(&paths.models_dir()),
        Some(log.join(format!("{}.log", spec.id))),
    )))
}

/// Whether the embedder can run now: its file and the llama.cpp runtime are here.
pub fn embedder_ready(spec: &ModelSpec, paths: &AppPaths) -> bool {
    spec.is_downloaded(&paths.models_dir()) && llama::find_binary().is_some()
}

/// What attaching found, for status screens.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelStatus {
    pub profile: Profile,
    pub embedder: Option<&'static str>,
    pub reranker: Option<&'static str>,
    pub runtime_found: bool,
    pub embedder_downloaded: bool,
}

/// Give `engine` its configured embedding model if the model file and the
/// runtime are present. Nothing is downloaded here and no server is started
/// until a search or embedding needs one.
pub fn attach(engine: &mut Engine, paths: &AppPaths) -> ModelStatus {
    let spec = configured_embedder(engine);
    let downloaded = spec.is_downloaded(&paths.models_dir());
    let runtime_found = llama::find_binary().is_some();
    let rerank_spec = configured_reranker(engine).filter(|r| r.path_in(&paths.models_dir()).is_file() && runtime_found);
    let embedder = embedder_ready(spec, paths)
        .then(|| embedder_for(spec, paths).ok())
        .flatten();
    let reranker = rerank_spec.and_then(|r| reranker_for(r, paths).ok());
    let status = ModelStatus {
        profile: registry::detect_profile(),
        embedder: embedder.as_ref().map(|_| spec.id),
        reranker: reranker.as_ref().and_then(|_| rerank_spec.map(|r| r.id)),
        runtime_found,
        embedder_downloaded: downloaded,
    };
    engine.set_models(embedder, reranker, 20);
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(&AppPaths::at(dir.path())).unwrap();
        assert!(configured_reranker(&engine).is_none(), "reranking is off by default");
        set_reranking(&engine, true).unwrap();
        assert_eq!(configured_reranker(&engine).map(|m| m.id), Some(reranker_spec().id));
        set_reranking(&engine, false).unwrap();
        assert!(configured_reranker(&engine).is_none());

        assert_eq!(
            configured_embedder(&engine).id,
            registry::default_embedder(registry::detect_profile()).id,
            "the machine's default"
        );
        let granite = embedders().find(|m| m.id.starts_with("granite")).unwrap();
        set_embedding_model(&engine, granite.id).unwrap();
        assert_eq!(configured_embedder(&engine).id, granite.id);
        assert!(set_embedding_model(&engine, reranker_spec().id).is_err());
        assert!(set_embedding_model(&engine, "nope").is_err());
    }
}
