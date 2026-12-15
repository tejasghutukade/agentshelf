//! `agentshelf-mcp`: the agentshelf MCP server over stdio, for harnesses that
//! launch servers as child processes (Claude Code, Claude Desktop, Cursor,
//! Codex, ...). It opens the same index as the desktop app and the CLI;
//! SQLite's WAL mode lets them all read while one writes.
//!
//! stdout carries the MCP protocol; logs go to stderr (`AGENTSHELF_LOG=debug`).

use std::sync::Arc;

use agentshelf_core::autoindex::{self, AutoIndexer, SyncSummary};
use agentshelf_core::inference::Embedder;
use agentshelf_core::{AppPaths, Engine, EnginePool};
use agentshelf_mcp::AgentShelfServer;
use anyhow::Context;
use rmcp::ServiceExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("AGENTSHELF_LOG"))
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let mut args = std::env::args().skip(1);
    let mut home = None;
    let mut watch = true;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--home" => home = args.next(),
            "--no-watch" => watch = false,
            "--version" | "-V" => {
                println!("agentshelf-mcp {}", agentshelf_core::VERSION);
                return Ok(());
            }
            "--help" | "-h" => {
                println!(
                    "agentshelf-mcp [--home <data dir>] [--no-watch]\n\nMCP server (stdio) for the agentshelf document library.\nLinked files are re-indexed when they change unless --no-watch is given."
                );
                return Ok(());
            }
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }
    let paths = match home {
        Some(h) => AppPaths::at(h),
        None => AppPaths::discover()?,
    };
    // Several connections, so an agent's parallel tool calls don't queue.
    let pool =
        EnginePool::open(&paths, agentshelf_core::pool::DEFAULT_SIZE).context("opening the agentshelf database")?;
    // Semantic search when an embedding model and the runtime are installed.
    let status = agentshelf_infer::models::attach(&mut pool.get(), &paths);
    tracing::info!(embedder = ?status.embedder, "models attached");
    tracing::info!(home = %paths.root().display(), "agentshelf MCP server starting on stdio");

    // Keep the index current while the server runs, also when the app is closed.
    let _indexer = watch.then(|| {
        let hooks = EmbedChanged(pool.embedder());
        AutoIndexer::start(paths.clone(), autoindex::Options::default(), hooks)
    });

    let service = AgentShelfServer::from_shared(pool)
        .serve(rmcp::transport::stdio())
        .await
        .context("starting MCP service")?;
    // Agents end a stdio server by closing stdin, or with SIGTERM / Ctrl-C.
    // Either way, stop the model servers this process started before leaving.
    let result = tokio::select! {
        r = service.waiting() => r.map(|_| ()).map_err(anyhow::Error::from),
        _ = shutdown_signal() => Ok(()),
    };
    agentshelf_infer::llama::shutdown_all();
    if let Err(e) = &result {
        eprintln!("agentshelf-mcp: {e:#}");
    }
    // Exit now: the runtime would otherwise wait on the blocked stdin reader.
    std::process::exit(if result.is_ok() { 0 } else { 1 });
}

/// Resolves on Ctrl-C, or (Unix) SIGTERM / SIGHUP.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut hup)) = (signal(SignalKind::terminate()), signal(SignalKind::hangup())) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// After a sync, embed the chunks of changed documents (with the server's own
/// embedding model, when one is installed) so meaning-based search covers them.
struct EmbedChanged(Option<Arc<dyn Embedder>>);

impl autoindex::Hooks for EmbedChanged {
    fn opened(&self, engine: &mut Engine) {
        engine.set_models(self.0.clone(), None, 20);
    }

    fn done(&self, engine: &Engine, summary: &SyncSummary) {
        if self.0.is_none() {
            return;
        }
        for &id in &summary.changed_documents {
            if let Err(e) = engine.embed_pending(None, Some(id), 8, &mut |_| {}, &|| false) {
                tracing::warn!(document = id, "embedding failed: {e}");
                return;
            }
        }
    }
}
