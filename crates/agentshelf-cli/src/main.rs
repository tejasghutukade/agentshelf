//! `agentshelf`: command-line access to the engine. Used for development and
//! testing before the desktop UI exists.

use std::path::PathBuf;

use agentshelf_core::engine::DEFAULT_COLLECTION;
use agentshelf_core::ingest::SyncOutcome;
use agentshelf_core::read::{GrepRequest, ReadRequest, ReadTarget, VerifyRequest};
use agentshelf_core::search::{SearchMode, SearchRequest};
use agentshelf_core::{AppPaths, Engine};
use agentshelf_infer::{download, models, registry};
use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;

/// println! that exits quietly when stdout is closed (e.g. `| head`).
macro_rules! out {
    () => { out!("") };
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if let Err(e) = writeln!(std::io::stdout().lock(), $($arg)*) {
            if e.kind() == std::io::ErrorKind::BrokenPipe { std::process::exit(0) }
            panic!("writing to stdout: {e}");
        }
    }};
}

/// print! counterpart of `out!`.
macro_rules! outp {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if let Err(e) = write!(std::io::stdout().lock(), $($arg)*) {
            if e.kind() == std::io::ErrorKind::BrokenPipe { std::process::exit(0) }
            panic!("writing to stdout: {e}");
        }
    }};
}

#[derive(Parser)]
#[command(name = "agentshelf", version, about = "Local retrieval engine for very large files")]
struct Cli {
    /// Data directory (defaults to the platform app-data folder; also AGENTSHELF_HOME).
    #[arg(long, global = true)]
    home: Option<PathBuf>,

    /// Print machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create or migrate the database and print storage status.
    Status,
    /// Show how much disk space the data folder uses, and on what.
    Storage,
    /// List collections.
    Collections,
    /// List known models and whether they are downloaded; pick the embedding model.
    Models {
        /// Use this embedding model from now on (re-embeds on the next `embed`).
        #[arg(long)]
        use_embedder: Option<String>,
        /// Rerank with this model (downloaded on first use), or "none" to turn
        /// reranking off (the default).
        #[arg(long)]
        use_reranker: Option<String>,
    },
    /// Read scanned pages (images without text) with the OCR model, making them searchable.
    Ocr {
        /// Only this document id.
        #[arg(long)]
        doc: Option<i64>,
        /// Stop after this many pages (useful for trials).
        #[arg(long)]
        limit: Option<usize>,
        /// Just list the pending pages and an estimate; don't read anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Download the embedding model if needed and embed chunks that lack vectors.
    Embed {
        /// Only this document id.
        #[arg(long)]
        doc: Option<i64>,
        #[arg(short, long)]
        collection: Option<String>,
        /// Chunks per request.
        #[arg(long, default_value_t = 8)]
        batch: usize,
        /// Stop after this many chunks (useful for trials).
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Link files or folders into a collection (no copies) and index them.
    Add {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(short, long, default_value = DEFAULT_COLLECTION)]
        collection: String,
        /// Link only; don't index yet.
        #[arg(long)]
        no_sync: bool,
    },
    /// Unlink a file or folder; its documents leave the index.
    Remove {
        path: PathBuf,
        #[arg(short, long, default_value = DEFAULT_COLLECTION)]
        collection: String,
    },
    /// Re-scan a collection's sources and index new or changed files.
    Sync {
        #[arg(short, long, default_value = DEFAULT_COLLECTION)]
        collection: String,
    },
    /// List indexed documents.
    Docs {
        /// Limit to one collection (default: all).
        #[arg(short, long)]
        collection: Option<String>,
    },
    /// Keyword search (words + exact codes) with references.
    Search {
        #[arg(required = true)]
        query: Vec<String>,
        #[arg(short, long)]
        collection: Option<String>,
        /// Limit to one document id.
        #[arg(long)]
        doc: Option<i64>,
        #[arg(short, long, value_enum, default_value_t = Mode::Auto)]
        mode: Mode,
        #[arg(short = 'k', long, default_value_t = 10)]
        limit: usize,
    },
    /// Regex (or literal) search over extracted text, line by line.
    Grep {
        pattern: String,
        #[arg(short, long)]
        collection: Option<String>,
        #[arg(long)]
        doc: Option<i64>,
        /// Case-insensitive.
        #[arg(short, long)]
        ignore_case: bool,
        /// Treat the pattern as a literal string.
        #[arg(short = 'F', long)]
        fixed: bool,
        /// Lines of context before and after.
        #[arg(short = 'C', long, default_value_t = 0)]
        context: usize,
        #[arg(short = 'm', long, default_value_t = 50)]
        max: usize,
    },
    /// Read text by reference, page range, byte range or section.
    Read {
        /// A shelf:// reference from search/grep/outline/verify.
        reference: Option<String>,
        #[arg(long)]
        doc: Option<i64>,
        /// Page range, e.g. 12 or 12-14 (requires --doc).
        #[arg(long)]
        pages: Option<String>,
        /// Byte range, e.g. 1000-5000 or 1000- (requires --doc).
        #[arg(long)]
        bytes: Option<String>,
        #[arg(long)]
        section: Option<i64>,
        /// Extra bytes of context on each side.
        #[arg(long, default_value_t = 0)]
        context: u64,
        #[arg(long, default_value_t = 32_000)]
        max_bytes: u64,
    },
    /// Show a document's outline (headings / bookmarks).
    Outline { doc: i64 },
    /// Check that a quote appears verbatim (or nearly) and where.
    Verify {
        quote: String,
        #[arg(short, long)]
        collection: Option<String>,
        #[arg(long)]
        doc: Option<i64>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Auto,
    Words,
    Exact,
    Semantic,
}

fn main() -> anyhow::Result<()> {
    let result = run();
    // However the command ended, don't leave a model server running.
    agentshelf_infer::llama::shutdown_all();
    result
}

fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_env("AGENTSHELF_LOG"))
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let paths = match &cli.home {
        Some(home) => AppPaths::at(home),
        None => AppPaths::discover()?,
    };
    let mut engine = Engine::open(&paths).context("opening the agentshelf database")?;
    let model_status = models::attach(&mut engine, &paths);
    let json = cli.json;

    match cli.command {
        Command::Storage => {
            let u = engine.storage_usage(&paths)?;
            if json {
                return print_json(&u);
            }
            let mb = |b: u64| format!("{:>10.1} MB", b as f64 / 1e6);
            let d = &u.database;
            out!("total             {}   {}", mb(u.total_bytes), paths.root().display());
            out!("index database    {}", mb(d.file_bytes));
            out!("  extracted text  {}", mb(d.text_bytes));
            out!("  search indexes  {}", mb(d.index_bytes));
            out!("  vectors         {}", mb(d.vector_bytes));
            out!("  OCR output      {}", mb(d.ocr_bytes));
            out!("  free space      {}", mb(d.free_bytes));
            out!("  write-ahead log {}", mb(d.wal_bytes));
            out!("models            {}", mb(u.models_bytes));
            for m in &u.models {
                out!("  {:<40} {}", m.name, mb(m.bytes));
            }
            out!("logs              {}", mb(u.logs_bytes));
            out!("other             {}", mb(u.other_bytes));
            for l in &u.libraries {
                out!(
                    "library {:<20} {} (about) · {} documents, {} of files indexed in place",
                    l.name,
                    mb(l.estimated_bytes),
                    l.documents,
                    mb(l.source_bytes).trim()
                );
            }
        }
        Command::Status => {
            let info = engine.storage_info()?;
            if json {
                return print_json(&info);
            }
            out!("agentshelf {}", agentshelf_core::VERSION);
            out!("data dir      {}", paths.root().display());
            out!("database      {}", info.path.display());
            out!("schema        v{}", info.schema_version);
            out!("sqlite        {} (journal: {})", info.sqlite_version, info.journal_mode);
            out!("sqlite-vec    {}", info.sqlite_vec_version);
            out!("fts5          {}", if info.fts5 { "yes" } else { "no" });
            out!(
                "pdf support   {}",
                if engine.pdf_support() {
                    "yes"
                } else {
                    "no (PDFium not found)"
                }
            );
            let spec = models::configured_embedder(&engine);
            let conn = engine.database().connection();
            let total: i64 = conn.query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))?;
            let done: i64 = conn.query_row(
                "SELECT count(*) FROM chunk_embeddings WHERE model = ?1",
                [spec.id],
                |r| r.get(0),
            )?;
            let state = if model_status.embedder_downloaded {
                "downloaded"
            } else {
                "not downloaded"
            };
            out!(
                "embeddings    {} ({state}): {done}/{total} chunks{}",
                spec.name,
                if model_status.runtime_found {
                    ""
                } else {
                    "; llama.cpp runtime not found"
                }
            );
        }
        Command::Models {
            use_embedder,
            use_reranker,
        } => {
            if let Some(id) = use_reranker {
                if id == "none" {
                    models::set_reranking(&engine, false)?;
                    out!("reranking turned off");
                } else {
                    let spec = registry::find(&id)
                        .filter(|m| m.role == agentshelf_infer::Role::Reranker)
                        .ok_or_else(|| anyhow::anyhow!("unknown reranker '{id}'"))?;
                    if !spec.is_downloaded(&paths.models_dir()) {
                        eprintln!("downloading {} ({} MB)…", spec.name, spec.size_bytes / 1_000_000);
                        download::ensure_model(spec, &paths.models_dir(), &mut |_, _| {})?;
                    }
                    models::set_setting(engine.database().connection(), "reranker_model", spec.id)?;
                    out!("reranking on, using {}", spec.name);
                }
            }
            if let Some(id) = use_embedder {
                let spec = registry::find(&id).ok_or_else(|| anyhow::anyhow!("unknown model '{id}'"))?;
                models::set_setting(engine.database().connection(), "embedding_model", spec.id)?;
                out!("embedding model set to {}", spec.name);
            }
            let current = models::configured_embedder(&engine).id;
            let current_rerank = models::configured_reranker(&engine).map(|m| m.id);
            out!("profile: {:?}", registry::detect_profile());
            for m in registry::MODELS {
                let present = m.is_downloaded(&paths.models_dir());
                out!(
                    "{} {:<28} {:<10} {:>5} MB  {}  [{}]",
                    if m.id == current || Some(m.id) == current_rerank {
                        "*"
                    } else {
                        " "
                    },
                    m.id,
                    format!("{:?}", m.role).to_lowercase(),
                    m.size_bytes / 1_000_000,
                    m.license,
                    if present { "downloaded" } else { "not downloaded" }
                );
            }
        }
        Command::Ocr { doc, limit, dry_run } => {
            let pending = engine.ocr_pending(doc)?;
            if pending.is_empty() {
                out!("no scanned pages are waiting for OCR");
                return Ok(());
            }
            let spec = models::ocr_spec();
            let n = limit.map_or(pending.len(), |l| l.min(pending.len()));
            out!(
                "{} scanned pages pending in {} documents; reading {n} now.",
                pending.len(),
                pending
                    .iter()
                    .map(|p| p.document_id)
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
            );
            if dry_run {
                for p in pending.iter().take(20) {
                    out!("  {} p.{}", p.path, p.page_no);
                }
                return Ok(());
            }
            if !spec.is_downloaded(&paths.models_dir()) {
                eprintln!("downloading {} ({} MB)…", spec.name, spec.total_bytes() / 1_000_000);
                let mut last = 0;
                download::ensure_model(spec, &paths.models_dir(), &mut |done, total| {
                    let pct = done * 100 / total.max(1);
                    if pct >= last + 10 {
                        last = pct;
                        eprintln!("  {pct}%");
                    }
                })?;
            }
            let ocr = models::ocr_for(&paths)
                .ok_or_else(|| anyhow::anyhow!("the OCR model or llama.cpp runtime is missing"))?;
            let started = std::time::Instant::now();
            let done = std::cell::Cell::new(0usize);
            let res = engine.run_ocr(
                ocr.as_ref(),
                doc,
                &mut |p, item| {
                    done.set(p.pages_done);
                    if !json {
                        let per = started.elapsed().as_secs_f64() / p.pages_done as f64;
                        eprintln!(
                            "  page {} of {}: {} p.{}  ({:.0}s/page, ~{:.0} min left)",
                            p.pages_done,
                            n,
                            item.path.rsplit(['/', '\\']).next().unwrap_or(&item.path),
                            item.page_no,
                            per,
                            per * (n - p.pages_done) as f64 / 60.0
                        );
                    }
                },
                &|| done.get() >= n,
            )?;
            out!(
                "read {} pages in {:.0}s; the text is now searchable",
                res.pages_done,
                started.elapsed().as_secs_f64()
            );
        }
        Command::Embed {
            doc,
            collection,
            batch,
            limit,
        } => {
            let spec = models::configured_embedder(&engine);
            if !spec.is_downloaded(&paths.models_dir()) {
                eprintln!("downloading {} ({} MB)…", spec.name, spec.size_bytes / 1_000_000);
                let mut last = 0;
                download::ensure_model(spec, &paths.models_dir(), &mut |done, total| {
                    let pct = done * 100 / total.max(1);
                    if pct >= last + 10 {
                        last = pct;
                        eprintln!("  {pct}%");
                    }
                })?;
            }
            engine.set_models(
                Some(models::embedder_for(spec, &paths).map_err(|e| anyhow::anyhow!(e))?),
                None,
                20,
            );
            let started = std::time::Instant::now();
            let cid = collection_id(&engine, &collection)?;
            let cap = limit.unwrap_or(i64::MAX);
            let total_done = std::cell::Cell::new(0i64);
            let res = engine.embed_pending(
                cid,
                doc,
                batch,
                &mut |p| {
                    total_done.set(p.done);
                    if !json {
                        let secs = started.elapsed().as_secs_f64().max(0.001);
                        eprint!(
                            "\r  {} embedded, {} remaining ({:.1} chunks/s)   ",
                            p.done,
                            p.remaining,
                            p.done as f64 / secs
                        );
                    }
                },
                &|| total_done.get() >= cap,
            )?;
            if !json {
                eprintln!();
            }
            out!(
                "embedded {} chunks with {} in {:.0}s; {} remaining",
                res.done,
                spec.name,
                started.elapsed().as_secs_f64(),
                res.remaining
            );
        }
        Command::Collections => {
            let collections = engine.collections()?;
            if json {
                return print_json(&collections);
            }
            for c in collections {
                let sources = engine.sources(c.id)?;
                out!("{:>4}  {}  ({} sources)", c.id, c.name, sources.len());
            }
        }
        Command::Add {
            paths,
            collection,
            no_sync,
        } => {
            let c = engine.ensure_collection(&collection)?;
            for p in &paths {
                let s = engine.add_source(c.id, p)?;
                if !json {
                    eprintln!("linked {} {}", s.kind, s.path);
                }
            }
            if !no_sync {
                return sync(&engine, c.id, json);
            }
        }
        Command::Remove { path, collection } => {
            let c = engine.collection(&collection)?;
            let removed = engine.remove_source(c.id, &path)?;
            if !removed {
                bail!("{} is not a source of collection '{}'", path.display(), collection);
            }
            if !json {
                out!("removed {}", path.display());
            }
        }
        Command::Sync { collection } => {
            let c = engine.collection(&collection)?;
            return sync(&engine, c.id, json);
        }
        Command::Docs { collection } => {
            let docs = engine.documents(collection_id(&engine, &collection)?)?;
            if json {
                return print_json(&docs);
            }
            for d in docs {
                let pages = d.page_count.map(|p| format!("{p}p")).unwrap_or_default();
                out!(
                    "{:>5}  {:<8} {:<7} {:>6} {:>6}ch  {}{}",
                    d.id,
                    d.status,
                    d.kind,
                    pages,
                    d.chunk_count.unwrap_or(0),
                    d.path,
                    d.error.map(|e| format!("  [{e}]")).unwrap_or_default()
                );
            }
        }
        Command::Search {
            query,
            collection,
            doc,
            mode,
            limit,
        } => {
            let mode = match mode {
                Mode::Auto => SearchMode::Auto,
                Mode::Words => SearchMode::Words,
                Mode::Exact => SearchMode::Exact,
                Mode::Semantic => SearchMode::Semantic,
            };
            let res = engine.search(&SearchRequest {
                query: query.join(" "),
                collection_id: collection_id(&engine, &collection)?,
                document_id: doc,
                mode,
                limit,
            })?;
            if json {
                return print_json(&res);
            }
            if res.hits.is_empty() {
                out!("no results");
            }
            for (i, h) in res.hits.iter().enumerate() {
                let pages = match (h.page_start, h.page_end) {
                    (Some(a), Some(b)) if a != b => format!("  pp. {a}-{b}"),
                    (Some(a), _) => format!("  p. {a}"),
                    _ => String::new(),
                };
                out!("{}. {}{}  [{}]", i + 1, h.section, pages, h.matched_by.join("+"));
                out!("   {}", h.reference);
                out!("   {}", one_line(&h.snippet));
            }
        }
        Command::Grep {
            pattern,
            collection,
            doc,
            ignore_case,
            fixed,
            context,
            max,
        } => {
            let res = engine.grep(&GrepRequest {
                pattern,
                literal: fixed,
                ignore_case,
                collection_id: collection_id(&engine, &collection)?,
                document_id: doc,
                context_lines: context,
                max_matches: max,
            })?;
            if json {
                return print_json(&res);
            }
            for m in &res.matches {
                let page = m.page.map(|p| format!(" p.{p}")).unwrap_or_default();
                for b in &m.before {
                    out!("  {b}");
                }
                out!("{}:{}{}: {}", m.path, m.line_number, page, m.line);
                for a in &m.after {
                    out!("  {a}");
                }
                out!("  -> {}", m.reference);
                if context > 0 {
                    out!("--");
                }
            }
            if res.truncated {
                eprintln!("(stopped at {} matches; raise --max for more)", res.matches.len());
            }
        }
        Command::Read {
            reference,
            doc,
            pages,
            bytes,
            section,
            context,
            max_bytes,
        } => {
            let target = match (reference, doc, pages, bytes, section) {
                (Some(r), None, None, None, None) => ReadTarget::Ref { reference: r },
                (None, None, None, None, Some(s)) => ReadTarget::Section { section_id: s },
                (None, Some(d), Some(p), None, None) => {
                    let (first, last) = parse_range(&p)?;
                    ReadTarget::Pages {
                        document_id: d,
                        first: first as u32,
                        last: last.map(|l| l as u32),
                    }
                }
                (None, Some(d), None, Some(b), None) => {
                    let (start, end) = parse_range(&b)?;
                    // A single number means "from here to the end".
                    let end = if b.contains('-') { end } else { None };
                    ReadTarget::Bytes {
                        document_id: d,
                        start,
                        end,
                    }
                }
                (None, Some(d), None, None, None) => ReadTarget::Bytes {
                    document_id: d,
                    start: 0,
                    end: None,
                },
                _ => bail!("give one of: a reference, --section, or --doc with optional --pages/--bytes"),
            };
            let res = engine.read(&ReadRequest {
                target,
                context_bytes: context,
                max_bytes,
            })?;
            if json {
                return print_json(&res);
            }
            let pages = match (res.page_start, res.page_end) {
                (Some(a), Some(b)) if a != b => format!(" pp. {a}-{b}"),
                (Some(a), _) => format!(" p. {a}"),
                _ => String::new(),
            };
            eprintln!("{}{}  {}", res.document.path, pages, res.reference);
            outp!("{}", res.text);
            if !res.text.ends_with('\n') {
                out!();
            }
            if let Some(next) = res.next {
                eprintln!("(truncated; continue with: agentshelf read '{next}')");
            }
        }
        Command::Outline { doc } => {
            let res = engine.outline(doc)?;
            if json {
                return print_json(&res);
            }
            out!(
                "{} ({})",
                res.document.title.as_deref().unwrap_or(&res.document.path),
                res.document.path
            );
            if res.sections.is_empty() {
                out!("  (no headings found)");
            }
            for s in res.sections {
                let indent = "  ".repeat(s.level as usize);
                let pages = match (s.page_start, s.page_end) {
                    (Some(a), Some(b)) if a != b => format!("  pp. {a}-{b}"),
                    (Some(a), _) => format!("  p. {a}"),
                    _ => String::new(),
                };
                out!("{indent}{}{}  [section {}]", s.title, pages, s.id);
            }
        }
        Command::Verify { quote, collection, doc } => {
            let res = engine.verify_quote(&VerifyRequest {
                quote,
                collection_id: collection_id(&engine, &collection)?,
                document_id: doc,
                max_locations: 10,
            })?;
            if json {
                return print_json(&res);
            }
            match res.match_kind {
                None => out!("NOT FOUND (checked {} documents)", res.documents_checked),
                Some(kind) => {
                    out!("FOUND ({kind:?})");
                    for l in &res.locations {
                        let page = l.page_start.map(|p| format!(" p.{p}")).unwrap_or_default();
                        out!("  {}{}  {}", l.path, page, l.reference);
                        out!("    \"{}\"", one_line(&l.text));
                    }
                }
            }
        }
    }
    Ok(())
}

fn sync(engine: &Engine, collection_id: i64, json: bool) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let report = engine.sync(collection_id, &mut |item| {
        if !json && item.outcome != SyncOutcome::Unchanged {
            let detail = item.detail.as_deref().map(|d| format!("  ({d})")).unwrap_or_default();
            eprintln!(
                "{:<9} {}{}",
                format!("{:?}", item.outcome).to_lowercase(),
                item.path,
                detail
            );
        }
    })?;
    if json {
        return print_json(&report);
    }
    eprintln!(
        "done in {:.1}s: {} added, {} updated, {} unchanged, {} missing, {} failed",
        started.elapsed().as_secs_f64(),
        report.added,
        report.updated,
        report.unchanged,
        report.missing,
        report.failed
    );
    Ok(())
}

fn print_json<T: Serialize>(value: &T) -> anyhow::Result<()> {
    out!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "12" -> (12, None as single), "12-14" -> (12, Some(14)), "12-" -> (12, None).
fn parse_range(s: &str) -> anyhow::Result<(u64, Option<u64>)> {
    match s.split_once('-') {
        None => {
            let n: u64 = s.trim().parse().with_context(|| format!("bad range: {s}"))?;
            Ok((n, Some(n)))
        }
        Some((a, b)) => {
            let a: u64 = a.trim().parse().with_context(|| format!("bad range: {s}"))?;
            let b = b.trim();
            Ok((
                a,
                if b.is_empty() {
                    None
                } else {
                    Some(b.parse().with_context(|| format!("bad range: {s}"))?)
                },
            ))
        }
    }
}

fn collection_id(engine: &Engine, name: &Option<String>) -> anyhow::Result<Option<i64>> {
    Ok(match name {
        Some(n) => Some(engine.collection(n)?.id),
        None => None,
    })
}
