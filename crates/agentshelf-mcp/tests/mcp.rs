//! End-to-end: an MCP client talks to the agentshelf server over an in-memory
//! pipe, lists the tools and calls each one against a small library.

use agentshelf_core::{AppPaths, Engine};
use agentshelf_mcp::AgentShelfServer;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use serde_json::json;

const GUIDE: &str = "# Operations Guide

## Startup errors

If the service fails with error code E-4021 during startup, the cache
directory is not writable. Fix the permissions and restart.

## Shutdown

The service drains connections for thirty seconds before exiting.
";

fn text(result: &rmcp::model::CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn tools_work_over_mcp() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let files = dir.path().join("files");
    std::fs::create_dir_all(&files)?;
    std::fs::write(files.join("guide.md"), GUIDE)?;
    let engine = Engine::open(&AppPaths::at(dir.path().join("data")))?;
    let c = engine.ensure_collection("default")?;
    engine.add_source(c.id, &files)?;
    engine.sync(c.id, &mut |_| {})?;

    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    let server = tokio::spawn(async move {
        AgentShelfServer::new(engine).serve(server_io).await?.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(client_io).await?;

    let info = client.peer_info().expect("server info");
    assert_eq!(info.server_info.as_ref().map(|i| i.name.as_str()), Some("agentshelf"));
    assert!(info.instructions.as_deref().unwrap_or("").contains("verify_quote"));

    let mut tools: Vec<String> = client
        .list_all_tools()
        .await?
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    tools.sort();
    assert_eq!(
        tools,
        ["grep", "list_documents", "outline", "read", "search", "verify_quote"]
    );

    let call = |name: &'static str, args: serde_json::Value| {
        let params = CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone());
        client.call_tool(params)
    };

    let docs = text(&call("list_documents", json!({})).await?);
    assert!(docs.contains("id 1: Operations Guide"), "{docs}");

    let search = text(&call("search", json!({"query": "cache directory permissions"})).await?);
    assert!(search.contains("Startup errors"), "{search}");
    assert!(search.contains("ref: shelf://1/1#"), "{search}");
    assert!(
        search.contains("Fix the permissions"),
        "passage text included within budget: {search}"
    );

    let exact = text(&call("search", json!({"query": "E-4021", "mode": "exact"})).await?);
    assert!(exact.contains("E-4021"), "{exact}");

    let outline = text(&call("outline", json!({"document_id": 1})).await?);
    assert!(
        outline.contains("Startup errors") && outline.contains("section_id"),
        "{outline}"
    );

    let grep = text(&call("grep", json!({"pattern": "thirty seconds"})).await?);
    assert!(
        grep.contains("> The service drains connections for thirty seconds"),
        "{grep}"
    );

    let reference = search
        .lines()
        .find_map(|l| l.strip_prefix("ref: "))
        .unwrap()
        .to_string();
    let read = text(&call("read", json!({"ref": reference})).await?);
    assert!(read.contains("cache\ndirectory is not writable"), "{read}");

    let ok = text(&call("verify_quote", json!({"quote": "the cache directory is not writable"})).await?);
    assert!(ok.starts_with("FOUND"), "{ok}");
    let bad = text(&call("verify_quote", json!({"quote": "the cache directory is read-only"})).await?);
    assert!(bad.starts_with("NOT FOUND"), "{bad}");

    // Tool-level errors reach the caller as error results, not protocol failures.
    let missing = call("outline", json!({"document_id": 999})).await?;
    assert_eq!(missing.is_error, Some(true));
    assert!(text(&missing).contains("not found"));

    client.cancel().await?;
    server.abort();
    Ok(())
}

#[cfg(feature = "http")]
#[tokio::test]
async fn http_endpoint_requires_the_token() -> anyhow::Result<()> {
    use agentshelf_mcp::http;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    // The same provider the app's updater installs; fine for a loopback test.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let dir = tempfile::tempdir()?;
    let files = dir.path().join("files");
    std::fs::create_dir_all(&files)?;
    std::fs::write(files.join("guide.md"), GUIDE)?;
    let paths = AppPaths::at(dir.path().join("data"));
    let engine = Engine::open(&paths)?;
    let c = engine.ensure_collection("default")?;
    engine.add_source(c.id, &files)?;
    engine.sync(c.id, &mut |_| {})?;

    let token = http::load_or_create_token(paths.root())?;
    assert_eq!(token, http::load_or_create_token(paths.root())?, "token persists");
    let cancel = http::CancellationToken::new();
    let (endpoint, handle) = http::serve(
        agentshelf_core::EnginePool::from_engine(engine),
        0,
        token.clone(),
        cancel.clone(),
    )
    .await?;

    // Without the token: 401.
    let status = reqwest::Client::new()
        .post(&endpoint.url)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await?
        .status();
    assert_eq!(status, 401);

    // With the token: a full MCP session works.
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(endpoint.url.clone()).auth_header(token),
    );
    let client = ().serve(transport).await?;
    let tools = client.list_all_tools().await?;
    assert_eq!(tools.len(), 6);
    let params = CallToolRequestParams::new("search")
        .with_arguments(json!({"query": "thirty seconds"}).as_object().unwrap().clone());
    let res = text(&client.call_tool(params).await?);
    assert!(res.contains("Shutdown"), "{res}");

    client.cancel().await?;
    cancel.cancel();
    handle.await?;
    Ok(())
}
