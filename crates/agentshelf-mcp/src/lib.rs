//! agentshelf MCP server: exposes the engine's retrieval tools to agents
//! (Claude, Cursor, Codex, ...).
//!
//! Tool results are compact, readable text rather than JSON: that is what the
//! model reads, and it costs far fewer tokens. Every passage carries an
//! `shelf://` reference that `read` resolves and `verify_quote` checks against.

#[cfg(feature = "http")]
pub mod http;

use std::fmt::Write as _;
use std::sync::Arc;

use agentshelf_core::parse::DocKind;
use agentshelf_core::read::{GrepRequest, MatchKind, ReadRequest, ReadTarget, VerifyRequest};
use agentshelf_core::search::{SearchMode, SearchRequest};
use agentshelf_core::{Engine, EnginePool};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

/// Name this server reports to MCP clients.
pub const SERVER_NAME: &str = "agentshelf";

/// Rough bytes per token for budgeting output (English text).
const BYTES_PER_TOKEN: usize = 4;

const INSTRUCTIONS: &str = "AgentShelf searches the user's local document library (PDFs, Word documents, PowerPoint decks, spreadsheets, CSV, web pages, Markdown and text files) and returns exact passages with references. Spreadsheet rows read as `Row N: Column: value | ...`, so cite the sheet and row; Word passages carry their section and clause number; PowerPoint slides are cited as slides (slide 12); web-page outlines include an `open:` link to the heading's spot.

Workflow:
1. list_documents to see what is available (ids, titles, page counts).
2. search with the user's question or key terms. Scope to a document_id when you know the document. Search combines meaning-based matching with exact matches for codes, IDs and quoted phrases when the library has been embedded; use mode=exact when you need only literal matches. If results are poor, retry with the words the document itself would use (e.g. 'purchases of property, plant and equipment' rather than 'capex').
   A question with several parts (two companies, two sources, before and after) needs one search per part: one query finds the passages for the part it is closest to and misses the others.
3. read a result's ref (shelf://...) to get more context, a whole section (section_id from outline) or a page range.
4. grep for every occurrence of a term or pattern, with page numbers.
5. Before quoting, call verify_quote and cite the returned ref and page.

Always cite passages with their ref and page number. Do not present text that you did not read through these tools as a quote.";

/// The MCP server. Cheap to clone; all clones share one pool of engines, so
/// a slow call doesn't hold up others.
#[derive(Clone)]
pub struct AgentShelfServer {
    engine: Arc<EnginePool>,
    tool_router: ToolRouter<Self>,
}

impl AgentShelfServer {
    pub fn new(engine: Engine) -> Self {
        Self::from_shared(EnginePool::from_engine(engine))
    }

    /// Share engines with other parts of the process (e.g. the desktop app).
    pub fn from_shared(engine: Arc<EnginePool>) -> Self {
        Self {
            engine,
            tool_router: Self::tool_router(),
        }
    }

    /// Run `f` against the engine on a blocking thread (SQLite calls block).
    async fn run<F>(&self, f: F) -> Result<CallToolResult, ErrorData>
    where
        F: FnOnce(&Engine) -> agentshelf_core::Result<String> + Send + 'static,
    {
        let engine = self.engine.clone();
        let result = tokio::task::spawn_blocking(move || f(&engine.get()).map_err(|e| e.to_string()))
            .await
            .map_err(|e| ErrorData::internal_error(format!("tool task failed: {e}"), None))?;
        Ok(match result {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        })
    }
}

// ---------------------------------------------------------------- parameters

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDocumentsParams {
    /// Only documents whose title or path contains this text (case-insensitive).
    #[serde(default)]
    pub filter: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchParams {
    /// What to look for: a question or key terms. Put exact phrases in double quotes.
    pub query: String,
    /// "auto" (default): words plus exact matching of quoted phrases and codes.
    /// "words": keyword search only. "exact": exact substring, e.g. an error
    /// code. "semantic": meaning-based only (needs an embedded library).
    #[serde(default)]
    pub mode: Option<String>,
    /// Restrict to one document (id from list_documents).
    #[serde(default)]
    pub document_id: Option<i64>,
    /// Maximum results (default 8, max 30).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Approximate token budget for passage text; results beyond it show a
    /// short snippet only (default 4000).
    #[serde(default)]
    pub budget_tokens: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadParams {
    /// A shelf:// reference returned by search, grep, outline or verify_quote.
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    /// Document id (with `pages`, or alone to read from the start).
    #[serde(default)]
    pub document_id: Option<i64>,
    /// Page range for PDFs, e.g. "12" or "12-14" (requires document_id).
    #[serde(default)]
    pub pages: Option<String>,
    /// A section id from outline.
    #[serde(default)]
    pub section_id: Option<i64>,
    /// Extra characters of context before and after (default 0, max 20000).
    #[serde(default)]
    pub context_chars: Option<u64>,
    /// Maximum tokens to return (default 4000, max 20000). Long reads are
    /// truncated with a ref to continue from.
    #[serde(default)]
    pub max_tokens: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OutlineParams {
    /// Document id from list_documents.
    pub document_id: i64,
    /// Deepest heading level to show (default 3).
    #[serde(default)]
    pub max_depth: Option<u8>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GrepParams {
    /// Text to find. Treated literally unless `regex` is true.
    pub pattern: String,
    /// Interpret `pattern` as a regular expression (default false).
    #[serde(default)]
    pub regex: Option<bool>,
    /// Match case exactly (default false: case-insensitive).
    #[serde(default)]
    pub case_sensitive: Option<bool>,
    /// Restrict to one document.
    #[serde(default)]
    pub document_id: Option<i64>,
    /// Lines of context around each match (default 1, max 5).
    #[serde(default)]
    pub context_lines: Option<usize>,
    /// Maximum matching lines (default 30, max 200).
    #[serde(default)]
    pub max_matches: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VerifyQuoteParams {
    /// The exact text you intend to quote.
    pub quote: String,
    /// Restrict to one document.
    #[serde(default)]
    pub document_id: Option<i64>,
}

// ---------------------------------------------------------------- tools

#[tool_router]
impl AgentShelfServer {
    /// List the documents in the user's library: ids, titles, files, page and
    /// chunk counts, and indexing status.
    #[tool(
        description = "List the documents in the user's local library with their ids, titles, page counts and status. Use the ids to scope search, outline and read."
    )]
    async fn list_documents(
        &self,
        Parameters(p): Parameters<ListDocumentsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.run(move |engine| {
            let filter = p.filter.map(|f| f.to_lowercase());
            let docs = engine.documents(None)?;
            let mut out = String::new();
            let mut shown = 0;
            for d in &docs {
                let title = d.title.clone().unwrap_or_default();
                if let Some(f) = &filter
                    && !title.to_lowercase().contains(f)
                    && !d.path.to_lowercase().contains(f)
                {
                    continue;
                }
                shown += 1;
                let pages = d.page_count.map(|p| format!(", {p} pages")).unwrap_or_default();
                let status = if d.status == "indexed" {
                    String::new()
                } else {
                    format!(" [{}]", d.status)
                };
                let ocr = match d.pages_without_text {
                    Some(n) if n > 0 => format!(
                        ", {n} scanned pages not searchable yet (the user can read them with OCR in the AgentShelf app)"
                    ),
                    _ => String::new(),
                };
                let notice = d.notice.as_deref().map(|n| format!(" ({n})")).unwrap_or_default();
                let _ = writeln!(
                    out,
                    "id {}: {} — {}{pages}{ocr}{status}{notice}",
                    d.id,
                    display_title(&title, &d.path),
                    file_name(&d.path)
                );
            }
            if shown == 0 {
                out.push_str(if docs.is_empty() {
                    "The library is empty. Ask the user to add documents in the AgentShelf app."
                } else {
                    "No documents match that filter."
                });
            } else {
                out.insert_str(0, &format!("{shown} documents:\n"));
            }
            Ok(out)
        })
        .await
    }

    /// Search the library and return the best passages with references.
    #[tool(
        description = "Search the user's documents. Returns ranked passages with document, section, page numbers and a shelf:// ref for each. Combines keyword and meaning-based matching: quote exact phrases; mode=exact for codes and IDs; use the document's own vocabulary if results are poor. Search once per part of a multi-part question."
    )]
    async fn search(&self, Parameters(p): Parameters<SearchParams>) -> Result<CallToolResult, ErrorData> {
        let mode = match p.mode.as_deref().unwrap_or("auto") {
            "auto" => SearchMode::Auto,
            "words" => SearchMode::Words,
            "exact" => SearchMode::Exact,
            "semantic" => SearchMode::Semantic,
            other => {
                return Err(ErrorData::invalid_params(
                    format!("unknown mode '{other}' (use auto, words, exact or semantic)"),
                    None,
                ));
            }
        };
        let limit = p.limit.unwrap_or(8).clamp(1, 30);
        let budget = p.budget_tokens.unwrap_or(4000).clamp(200, 20_000) * BYTES_PER_TOKEN;
        self.run(move |engine| {
            let res = engine.search(&SearchRequest {
                query: p.query.clone(),
                collection_id: None,
                document_id: p.document_id,
                mode,
                limit,
            })?;
            if res.hits.is_empty() {
                return Ok(format!(
                    "No results for {:?}. Try different words (the document's own terminology), fewer words, mode=exact for codes, or grep.",
                    p.query
                ));
            }
            let mut out = format!("{} results for {:?}:\n", res.hits.len(), p.query);
            let mut used = 0usize;
            for (i, h) in res.hits.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "\n[{}] {}{} — {}\nref: {}",
                    i + 1,
                    h.section,
                    pages(&h.path, h.page_start, h.page_end).map(|p| format!(" ({p})")).unwrap_or_default(),
                    file_name(&h.path),
                    h.reference
                );
                let len = (h.byte_end - h.byte_start) as usize;
                if used + len <= budget {
                    let text = engine
                        .read(&ReadRequest {
                            target: ReadTarget::Ref { reference: h.reference.clone() },
                            context_bytes: 0,
                            max_bytes: len as u64,
                        })?
                        .text;
                    used += text.len();
                    out.push_str(text.trim_end());
                    out.push('\n');
                } else {
                    let _ = writeln!(out, "snippet: {}", one_line(&h.snippet.replace(['«', '»'], "")));
                }
            }
            if used >= budget {
                out.push_str("\n(Passage text limited by budget_tokens; read a ref for the full passage.)\n");
            }
            for note in &res.notes {
                let _ = write!(out, "\nNote: {note}\n");
            }
            Ok(out)
        })
        .await
    }

    /// Read exact text by reference, page range, section or document.
    #[tool(
        description = "Read exact source text: a shelf:// ref (optionally with surrounding context), a page range of a document, an outline section, or a document from the start. Long reads are truncated with a ref to continue from."
    )]
    async fn read(&self, Parameters(p): Parameters<ReadParams>) -> Result<CallToolResult, ErrorData> {
        let target = match (&p.reference, p.document_id, &p.pages, p.section_id) {
            (Some(r), _, _, _) => ReadTarget::Ref { reference: r.clone() },
            (None, _, _, Some(s)) => ReadTarget::Section { section_id: s },
            (None, Some(d), Some(range), None) => {
                let (first, last) = parse_pages(range).ok_or_else(|| {
                    ErrorData::invalid_params(format!("bad page range '{range}' (use e.g. 12 or 12-14)"), None)
                })?;
                ReadTarget::Pages {
                    document_id: d,
                    first,
                    last: Some(last),
                }
            }
            (None, Some(d), None, None) => ReadTarget::Bytes {
                document_id: d,
                start: 0,
                end: None,
            },
            _ => {
                return Err(ErrorData::invalid_params(
                    "give ref, section_id, or document_id (optionally with pages)",
                    None,
                ));
            }
        };
        let context = p.context_chars.unwrap_or(0).min(20_000);
        let max_bytes = p.max_tokens.unwrap_or(4000).clamp(100, 20_000) * BYTES_PER_TOKEN as u64;
        self.run(move |engine| {
            let r = engine.read(&ReadRequest {
                target,
                context_bytes: context,
                max_bytes,
            })?;
            let title = display_title(r.document.title.as_deref().unwrap_or(""), &r.document.path);
            let mut out = format!(
                "{}{} — {}\nref: {}\n\n{}",
                title,
                pages(&r.document.path, r.page_start, r.page_end)
                    .map(|p| format!(" ({p})"))
                    .unwrap_or_default(),
                file_name(&r.document.path),
                r.reference,
                r.text.trim_end()
            );
            if let Some(next) = r.next {
                let _ = write!(out, "\n\n(Truncated. Continue with read ref={next})");
            }
            Ok(out)
        })
        .await
    }

    /// The headings or bookmarks of a document, with page ranges.
    #[tool(
        description = "Show a document's outline (headings or PDF bookmarks) with page ranges and section ids. Read a section with read(section_id=...)."
    )]
    async fn outline(&self, Parameters(p): Parameters<OutlineParams>) -> Result<CallToolResult, ErrorData> {
        let max_depth = p.max_depth.unwrap_or(3).clamp(1, 6);
        self.run(move |engine| {
            let o = engine.outline(p.document_id)?;
            let d = &o.document;
            let mut out = format!(
                "{} — {}{}\n",
                display_title(d.title.as_deref().unwrap_or(""), &d.path),
                file_name(&d.path),
                d.page_count
                    .map(|n| format!(", {n} {}", if is_slides(&d.path) { "slides" } else { "pages" }))
                    .unwrap_or_default()
            );
            let shown: Vec<_> = o.sections.iter().filter(|s| s.level <= max_depth).collect();
            if shown.is_empty() {
                out.push_str("No headings found. Use search, or read pages directly.");
            }
            for s in &shown {
                let _ = writeln!(
                    out,
                    "{}{}{}  [section_id {}]{}",
                    "  ".repeat(s.level.saturating_sub(1) as usize),
                    s.title,
                    pages(&d.path, s.page_start, s.page_end)
                        .map(|p| format!(" ({p})"))
                        .unwrap_or_default(),
                    s.id,
                    s.anchor
                        .as_deref()
                        .map(|a| format!("  open: {}", file_url(&d.path, a)))
                        .unwrap_or_default()
                );
            }
            let hidden = o.sections.len() - shown.len();
            if hidden > 0 {
                let _ = write!(out, "({hidden} deeper headings hidden; raise max_depth to see them)");
            }
            Ok(out)
        })
        .await
    }

    /// Find every line matching a term or pattern.
    #[tool(
        description = "Find every line containing a term (or matching a regex), with page numbers, line numbers and refs. Use for exhaustive lookups: all mentions of a name, code or clause."
    )]
    async fn grep(&self, Parameters(p): Parameters<GrepParams>) -> Result<CallToolResult, ErrorData> {
        self.run(move |engine| {
            let res = engine.grep(&GrepRequest {
                pattern: p.pattern.clone(),
                literal: !p.regex.unwrap_or(false),
                ignore_case: !p.case_sensitive.unwrap_or(false),
                collection_id: None,
                document_id: p.document_id,
                context_lines: p.context_lines.unwrap_or(1).min(5),
                max_matches: p.max_matches.unwrap_or(30).clamp(1, 200),
            })?;
            if res.matches.is_empty() {
                return Ok(format!(
                    "No lines match {:?} in {} documents.",
                    p.pattern, res.documents_searched
                ));
            }
            let mut out = format!(
                "{}{} matching lines for {:?}:\n",
                res.matches.len(),
                if res.truncated { "+" } else { "" },
                p.pattern
            );
            for m in &res.matches {
                let _ = writeln!(
                    out,
                    "\n{}{} line {} — ref: {}",
                    file_name(&m.path),
                    m.page.map(|p| format!(" p. {p}")).unwrap_or_default(),
                    m.line_number,
                    m.reference
                );
                for b in &m.before {
                    let _ = writeln!(out, "  {b}");
                }
                let _ = writeln!(out, "> {}", m.line);
                for a in &m.after {
                    let _ = writeln!(out, "  {a}");
                }
            }
            if res.truncated {
                out.push_str(
                    "\n(More matches exist; narrow the pattern, scope to a document_id, or raise max_matches.)",
                );
            }
            Ok(out)
        })
        .await
    }

    /// Check that a quote really appears in the sources, and where.
    #[tool(
        description = "Verify that a quote appears in the user's documents before you cite it. Returns whether it was found (exact, or after normalizing whitespace, hyphenation and quote marks, or ignoring case), with the verbatim source text, page and ref."
    )]
    async fn verify_quote(&self, Parameters(p): Parameters<VerifyQuoteParams>) -> Result<CallToolResult, ErrorData> {
        self.run(move |engine| {
            let res = engine.verify_quote(&VerifyRequest {
                quote: p.quote.clone(),
                collection_id: None,
                document_id: p.document_id,
                max_locations: 5,
            })?;
            let Some(kind) = res.match_kind else {
                return Ok(format!(
                    "NOT FOUND in {} documents checked. Do not present this as a quote; search or read the source and quote it verbatim.",
                    res.documents_checked
                ));
            };
            let how = match kind {
                MatchKind::Exact => "verbatim",
                MatchKind::Normalized => "after normalizing whitespace, line-break hyphenation and quote marks",
                MatchKind::CaseInsensitive => "only when ignoring case; quote the source text below",
            };
            let mut out = format!("FOUND {how} at {} location(s):\n", res.locations.len());
            for l in &res.locations {
                let _ = writeln!(
                    out,
                    "\n{}{} — ref: {}\nsource text: \"{}\"",
                    file_name(&l.path),
                    pages(&l.path, l.page_start, l.page_end).map(|p| format!(" {p}")).unwrap_or_default(),
                    l.reference,
                    one_line(&l.text)
                );
            }
            Ok(out)
        })
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for AgentShelfServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, agentshelf_core::VERSION))
            .with_instructions(INSTRUCTIONS)
    }
}

// ---------------------------------------------------------------- formatting

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn display_title<'a>(title: &'a str, path: &'a str) -> &'a str {
    if title.trim().is_empty() {
        file_name(path)
    } else {
        title
    }
}

/// Whether a document's pages are slides (PowerPoint).
fn is_slides(path: &str) -> bool {
    DocKind::from_path(std::path::Path::new(path)) == Some(DocKind::Presentation)
}

/// "p. 3", "pp. 3-5", or "slide 3", "slides 3-5" for presentations.
fn pages(path: &str, start: Option<u32>, end: Option<u32>) -> Option<String> {
    let (one, many) = if is_slides(path) {
        ("slide", "slides")
    } else {
        ("p.", "pp.")
    };
    match (start, end) {
        (Some(a), Some(b)) if a != b => Some(format!("{many} {a}-{b}")),
        (Some(a), _) => Some(format!("{one} {a}")),
        _ => None,
    }
}

/// A file:// link to a spot in a local web page.
fn file_url(path: &str, anchor: &str) -> String {
    let encode = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    let path = path.replace('\\', "/");
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    format!("file://{}#{}", encode(&path), encode(anchor))
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_pages(s: &str) -> Option<(u32, u32)> {
    match s.split_once('-') {
        None => {
            let n = s.trim().parse().ok()?;
            Some((n, n))
        }
        Some((a, b)) => {
            let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
            (a <= b).then_some((a, b))
        }
    }
}
