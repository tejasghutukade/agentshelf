//! Streamable HTTP endpoint for the MCP server, protected by a bearer token.
//!
//! Listens on loopback only. rmcp validates the Host header (loopback names
//! only) against DNS rebinding; the bearer token keeps other local processes
//! and web pages from using the library without the user's configuration.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use agentshelf_core::EnginePool;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde::Serialize;
pub use tokio_util::sync::CancellationToken;

use crate::AgentShelfServer;

/// Default port for the MCP endpoint (falls back to a free port if taken).
pub const DEFAULT_PORT: u16 = 47821;
/// Path of the MCP endpoint.
pub const MCP_PATH: &str = "/mcp";

/// Where the running endpoint can be reached.
#[derive(Debug, Clone, Serialize)]
pub struct HttpEndpoint {
    pub url: String,
    pub port: u16,
    pub token: String,
}

/// Load the bearer token from `dir/mcp-token`, creating one on first use.
/// The token persists so client configurations keep working across restarts.
pub fn load_or_create_token(dir: &Path) -> std::io::Result<String> {
    let path = dir.join("mcp-token");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let t = existing.trim();
        if t.len() >= 32 {
            return Ok(t.to_string());
        }
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::create_dir_all(dir)?;
    std::fs::write(&path, &token)?;
    restrict_to_owner(&path)?;
    Ok(token)
}

/// Write `dir/mcp-endpoint.json` so local tools can find the running endpoint.
pub fn write_discovery_file(dir: &Path, endpoint: &HttpEndpoint) -> std::io::Result<()> {
    let path = dir.join("mcp-endpoint.json");
    let body = serde_json::json!({ "url": endpoint.url, "token": endpoint.token, "pid": std::process::id() });
    std::fs::write(&path, serde_json::to_vec_pretty(&body)?)?;
    restrict_to_owner(&path)
}

#[cfg(unix)]
fn restrict_to_owner(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_to_owner(_path: &Path) -> std::io::Result<()> {
    // Files under %APPDATA% are already private to the user's profile.
    Ok(())
}

/// Start the MCP endpoint on `127.0.0.1:port` (or a free port if it is
/// taken). Runs until `cancel` is cancelled.
pub async fn serve(
    engine: Arc<EnginePool>,
    port: u16,
    token: String,
    cancel: CancellationToken,
) -> std::io::Result<(HttpEndpoint, tokio::task::JoinHandle<()>)> {
    let listener = match tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && port != 0 => {
            tracing::warn!(port, "MCP port in use; using a free port instead");
            tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?
        }
        Err(e) => return Err(e),
    };
    let port = listener.local_addr()?.port();

    let config = StreamableHttpServerConfig::default().with_cancellation_token(cancel.child_token());
    let mcp = StreamableHttpService::new(
        move || Ok(AgentShelfServer::from_shared(engine.clone())),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let app = axum::Router::new()
        .nest_service(MCP_PATH, mcp)
        .layer(middleware::from_fn_with_state(
            Arc::new(format!("Bearer {token}")),
            require_token,
        ));

    let endpoint = HttpEndpoint {
        url: format!("http://127.0.0.1:{port}{MCP_PATH}"),
        port,
        token,
    };
    tracing::info!(url = %endpoint.url, "MCP endpoint listening");
    let handle = tokio::spawn(async move {
        let shutdown = cancel.cancelled_owned();
        if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
            tracing::error!("MCP endpoint stopped: {e}");
        }
    });
    Ok((endpoint, handle))
}

async fn require_token(State(expected): State<Arc<String>>, request: Request, next: Next) -> Response {
    let ok = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| constant_time_eq(v.as_bytes(), expected.as_bytes()));
    if ok {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "missing or invalid bearer token",
        )
            .into_response()
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
