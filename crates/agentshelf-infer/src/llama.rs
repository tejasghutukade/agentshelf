//! A llama.cpp `llama-server` child process serving one model, plus the
//! embedder and reranker built on it.

use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use agentshelf_core::Error as CoreError;
use agentshelf_core::inference::{Embedder, Reranker};
use serde::Deserialize;
use serde_json::json;

use crate::InferError;
use crate::registry::ModelSpec;

/// Locate `llama-server`: `AGENTSHELF_LLAMA_DIR`, next to the app (installed
/// builds), or the development copy fetched by `scripts/fetch-llama.sh`.
pub fn find_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("AGENTSHELF_LLAMA_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.join("llama"));
        dirs.push(dir.join("../Resources/llama"));
        dirs.push(dir.to_path_buf());
    }
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("windows", "x86_64") => Some("win-x64"),
        _ => None,
    };
    if let Some(p) = platform {
        dirs.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../vendor/llama")
                .join(p)
                .join("bin"),
        );
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// What a server is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Embeddings,
    Reranking,
    /// Chat/vision completions (the OCR model).
    Generation,
}

/// A running llama-server. Killed when dropped, and by [`shutdown_all`].
pub struct LlamaServer {
    child: Arc<Mutex<Child>>,
    port: u16,
}

// ---------------------------------------------------------------- lifetime
//
// A llama-server must not outlive the process that started it. Drop covers
// the normal path, but quitting the app or a signal ends the process without
// running destructors, so every server is also kept in LIVE for
// shutdown_all(). A crash or force-quit runs no code at all: each server
// leaves a marker (its pid, and its owner's pid) in a temp folder, and the
// next AgentShelf process to start a server stops leftovers whose owner is
// gone. Servers of AgentShelf processes still running are left alone.

static LIVE: Mutex<Vec<Arc<Mutex<Child>>>> = Mutex::new(Vec::new());

/// Stop every llama-server this process started. Call on exit (app quit,
/// MCP server shutdown, a signal); safe to call more than once.
pub fn shutdown_all() {
    let children: Vec<_> = LIVE.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
    for child in children {
        stop(&child);
    }
}

fn stop(child: &Mutex<Child>) {
    if let Ok(mut c) = child.lock() {
        let pid = c.id();
        let _ = c.kill();
        let _ = c.wait();
        let _ = std::fs::remove_file(marker_dir().join(pid.to_string()));
    }
}

fn marker_dir() -> PathBuf {
    std::env::temp_dir().join("agentshelf-llama")
}

/// Record a new server so a later process can clean up after a crash.
fn mark(child_pid: u32) {
    let dir = marker_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join(child_pid.to_string()), std::process::id().to_string());
    }
}

/// Stop llama-servers left behind by AgentShelf processes that no longer run.
fn reap_orphans() {
    let Ok(entries) = std::fs::read_dir(marker_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let (Some(child), Some(owner)) = (
            path.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.parse::<u32>().ok()),
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok()),
        ) else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        if owner == std::process::id() || process_name(owner).is_some() {
            continue; // its owner still runs (and will stop it)
        }
        if process_name(child).is_some_and(|n| n.contains("llama-server")) {
            tracing::info!(
                pid = child,
                "stopping a llama-server left by an earlier AgentShelf process"
            );
            kill_pid(child);
        }
        let _ = std::fs::remove_file(&path);
    }
}

/// The running process's name, or None when no process has this pid.
fn process_name(pid: u32) -> Option<String> {
    #[cfg(windows)]
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    #[cfg(not(windows))]
    let out = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    // tasklist prints an "INFO: No tasks..." line, not CSV, when nothing matches.
    (!text.is_empty() && !text.starts_with("INFO:")).then_some(text)
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output();
    #[cfg(not(windows))]
    let _ = Command::new("kill").arg(pid.to_string()).output();
}

impl LlamaServer {
    /// Start serving `model_path` as an embedder (`reranking = false`) or reranker.
    pub fn start(spec: &ModelSpec, model_path: &Path, reranking: bool, log: Option<&Path>) -> Result<Self, InferError> {
        Self::start_with(
            spec,
            model_path,
            None,
            if reranking { Mode::Reranking } else { Mode::Embeddings },
            log,
        )
    }

    /// Start with an explicit mode and optional vision projector.
    pub fn start_with(
        spec: &ModelSpec,
        model_path: &Path,
        mmproj: Option<&Path>,
        mode: Mode,
        log: Option<&Path>,
    ) -> Result<Self, InferError> {
        let binary = find_binary().ok_or(InferError::NoRuntime)?;
        static REAPED: Once = Once::new();
        REAPED.call_once(reap_orphans);
        let port = free_port().map_err(|e| InferError::Server(e.to_string()))?;
        let mut cmd = Command::new(&binary);
        cmd.arg("-m")
            .arg(model_path)
            .args(["--host", "127.0.0.1", "--port"])
            .arg(port.to_string());
        cmd.args(["-np", "1", "-c"]).arg(spec.context.to_string());
        cmd.args(["-b", "2048", "-ub", "2048"]);
        match mode {
            Mode::Embeddings => {
                cmd.arg("--embeddings");
            }
            Mode::Reranking => {
                cmd.arg("--reranking");
            }
            Mode::Generation => {}
        }
        if let Some(p) = mmproj {
            cmd.arg("--mmproj").arg(p);
        }
        if let Some(p) = spec.pooling {
            cmd.args(["--pooling", p]);
        }
        // llama.cpp loads its backend libraries from the binary's folder.
        if let Some(dir) = binary.parent() {
            cmd.current_dir(dir);
        }
        let stderr = match log.and_then(|p| std::fs::File::create(p).ok()) {
            Some(f) => Stdio::from(f),
            None => Stdio::null(),
        };
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(stderr);
        let child = cmd
            .spawn()
            .map_err(|e| InferError::Server(format!("could not start {}: {e}", binary.display())))?;
        mark(child.id());
        let child = Arc::new(Mutex::new(child));
        if let Ok(mut live) = LIVE.lock() {
            live.push(child.clone());
        }
        let server = Self { child, port };
        server.wait_ready(Duration::from_secs(180))?;
        Ok(server)
    }

    fn wait_ready(&self, timeout: Duration) -> Result<(), InferError> {
        let deadline = Instant::now() + timeout;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .into();
        loop {
            let exited = self
                .child
                .lock()
                .map_err(|_| InferError::Server("llama-server handle poisoned".into()))?
                .try_wait()
                .map_err(|e| InferError::Server(e.to_string()))?;
            if let Some(status) = exited {
                return Err(InferError::Server(format!("llama-server exited early ({status})")));
            }
            if let Ok(mut r) = agent.get(format!("http://127.0.0.1:{}/health", self.port)).call()
                && r.status().as_u16() == 200
                && r.body_mut().read_to_string().is_ok_and(|b| b.contains("ok"))
            {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(InferError::Server("llama-server did not become ready in time".into()));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn post(&self, path: &str, body: &serde_json::Value) -> Result<ureq::http::Response<ureq::Body>, InferError> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(1800)))
            .build()
            .into();
        agent
            .post(format!("http://127.0.0.1:{}{path}", self.port))
            .send_json(body)
            .map_err(|e| InferError::Http(e.to_string()))
    }
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        if let Ok(mut live) = LIVE.lock() {
            live.retain(|c| !Arc::ptr_eq(c, &self.child));
        }
        stop(&self.child);
    }
}

fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?.port())
}

// ---------------------------------------------------------------- embedder

/// Embeddings from a llama-server, started on first use.
pub struct LlamaEmbedder {
    spec: ModelSpec,
    model_path: PathBuf,
    log: Option<PathBuf>,
    /// Texts per request.
    batch: usize,
    server: Mutex<Option<LlamaServer>>,
}

impl LlamaEmbedder {
    pub fn new(spec: ModelSpec, model_path: PathBuf, log: Option<PathBuf>) -> Self {
        Self {
            spec,
            model_path,
            log,
            batch: 8,
            server: Mutex::new(None),
        }
    }

    fn with_server<T>(&self, f: impl Fn(&LlamaServer) -> Result<T, InferError>) -> Result<T, InferError> {
        let mut guard = self
            .server
            .lock()
            .map_err(|_| InferError::Server("embedder lock poisoned".into()))?;
        if guard.is_none() {
            *guard = Some(LlamaServer::start(
                &self.spec,
                &self.model_path,
                false,
                self.log.as_deref(),
            )?);
        }
        match f(guard.as_ref().expect("started")) {
            Ok(v) => Ok(v),
            Err(first) => {
                // The server may have died; restart once and retry.
                *guard = None;
                *guard = Some(LlamaServer::start(
                    &self.spec,
                    &self.model_path,
                    false,
                    self.log.as_deref(),
                )?);
                f(guard.as_ref().expect("started")).map_err(|_| first)
            }
        }
    }

    fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, InferError> {
        #[derive(Deserialize)]
        struct Item {
            index: usize,
            embedding: Vec<f32>,
        }
        #[derive(Deserialize)]
        struct Resp {
            data: Vec<Item>,
        }
        let mut out = Vec::with_capacity(inputs.len());
        for group in inputs.chunks(self.batch) {
            let resp: Resp = self.with_server(|s| {
                let mut r = s.post("/v1/embeddings", &json!({ "input": group, "model": self.spec.id }))?;
                r.body_mut().read_json().map_err(|e| InferError::Http(e.to_string()))
            })?;
            let mut items = resp.data;
            items.sort_by_key(|i| i.index);
            if items.len() != group.len() {
                return Err(InferError::Server(format!(
                    "expected {} embeddings, got {}",
                    group.len(),
                    items.len()
                )));
            }
            out.extend(items.into_iter().map(|i| normalize(i.embedding)));
        }
        Ok(out)
    }
}

fn normalize(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

fn core_err(e: InferError) -> CoreError {
    CoreError::Inference(e.to_string())
}

impl Embedder for LlamaEmbedder {
    fn model_id(&self) -> &str {
        self.spec.id
    }

    fn dim(&self) -> usize {
        self.spec.dim.unwrap_or(0)
    }

    fn embed_documents(&self, texts: &[String]) -> agentshelf_core::Result<Vec<Vec<f32>>> {
        self.embed(texts).map_err(core_err)
    }

    fn embed_query(&self, query: &str) -> agentshelf_core::Result<Vec<f32>> {
        let text = format!("{}{query}", self.spec.query_prefix);
        self.embed(&[text])
            .map_err(core_err)?
            .pop()
            .ok_or_else(|| CoreError::Inference("no embedding returned".into()))
    }
}

// ---------------------------------------------------------------- reranker

/// Cross-encoder scores from a llama-server started with `--reranking`.
pub struct LlamaReranker {
    spec: ModelSpec,
    model_path: PathBuf,
    log: Option<PathBuf>,
    server: Mutex<Option<LlamaServer>>,
}

impl LlamaReranker {
    pub fn new(spec: ModelSpec, model_path: PathBuf, log: Option<PathBuf>) -> Self {
        Self {
            spec,
            model_path,
            log,
            server: Mutex::new(None),
        }
    }
}

impl Reranker for LlamaReranker {
    fn model_id(&self) -> &str {
        self.spec.id
    }

    fn rerank(&self, query: &str, documents: &[String]) -> agentshelf_core::Result<Vec<f32>> {
        #[derive(Deserialize)]
        struct Item {
            index: usize,
            relevance_score: f32,
        }
        #[derive(Deserialize)]
        struct Resp {
            results: Vec<Item>,
        }
        let mut guard = self
            .server
            .lock()
            .map_err(|_| CoreError::Inference("reranker lock poisoned".into()))?;
        if guard.is_none() {
            *guard =
                Some(LlamaServer::start(&self.spec, &self.model_path, true, self.log.as_deref()).map_err(core_err)?);
        }
        let server = guard.as_ref().expect("started");
        let mut resp = server
            .post(
                "/v1/rerank",
                &json!({ "query": query, "documents": documents, "model": self.spec.id }),
            )
            .map_err(core_err)?;
        let parsed: Resp = resp
            .body_mut()
            .read_json()
            .map_err(|e| CoreError::Inference(e.to_string()))?;
        let mut scores = vec![f32::MIN; documents.len()];
        for item in parsed.results {
            if let Some(slot) = scores.get_mut(item.index) {
                *slot = item.relevance_score;
            }
        }
        Ok(scores)
    }
}

// ---------------------------------------------------------------- OCR

/// Reads page images with the OCR model through a vision-enabled server.
pub struct LlamaOcr {
    spec: ModelSpec,
    model_path: PathBuf,
    mmproj_path: PathBuf,
    log: Option<PathBuf>,
    server: Mutex<Option<LlamaServer>>,
}

impl LlamaOcr {
    pub fn new(spec: ModelSpec, model_path: PathBuf, mmproj_path: PathBuf, log: Option<PathBuf>) -> Self {
        Self {
            spec,
            model_path,
            mmproj_path,
            log,
            server: Mutex::new(None),
        }
    }

    fn start(&self) -> Result<LlamaServer, InferError> {
        LlamaServer::start_with(
            &self.spec,
            &self.model_path,
            Some(&self.mmproj_path),
            Mode::Generation,
            self.log.as_deref(),
        )
    }
}

impl agentshelf_core::ocr::OcrEngine for LlamaOcr {
    fn model_id(&self) -> &str {
        self.spec.id
    }

    fn ocr_page(&self, png: &[u8]) -> agentshelf_core::Result<String> {
        #[derive(Deserialize)]
        struct Msg {
            content: String,
        }
        #[derive(Deserialize)]
        struct Choice {
            message: Msg,
        }
        #[derive(Deserialize)]
        struct Resp {
            choices: Vec<Choice>,
        }
        let mut guard = self
            .server
            .lock()
            .map_err(|_| CoreError::Inference("OCR lock poisoned".into()))?;
        if guard.is_none() {
            *guard = Some(self.start().map_err(core_err)?);
        }
        let body = json!({
            "model": self.spec.id,
            "temperature": 0,
            "max_tokens": 4096,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{}", base64(png)) } },
                    { "type": "text", "text": "document parsing." }
                ]
            }]
        });
        let attempt = |server: &LlamaServer| -> Result<String, InferError> {
            let mut resp = server.post("/v1/chat/completions", &body)?;
            let parsed: Resp = resp
                .body_mut()
                .read_json()
                .map_err(|e| InferError::Http(e.to_string()))?;
            parsed
                .choices
                .into_iter()
                .next()
                .map(|c| c.message.content)
                .ok_or_else(|| InferError::Server("no completion returned".into()))
        };
        match attempt(guard.as_ref().expect("started")) {
            Ok(text) => Ok(text),
            Err(first) => {
                // The server may have died; restart once.
                *guard = None;
                *guard = Some(self.start().map_err(core_err)?);
                attempt(guard.as_ref().expect("started")).map_err(|_| core_err(first))
            }
        }
    }
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
