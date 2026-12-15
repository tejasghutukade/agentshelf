//! Navigation and evidence tools: read a span, show the outline, grep, and
//! verify that a quote really appears in the source.

use std::collections::{BTreeSet, VecDeque};
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::parse::floor_char_boundary;
use crate::refs::Ref;

/// Basic facts about a document, included in tool responses.
#[derive(Debug, Clone, Serialize)]
pub struct DocBrief {
    pub id: i64,
    pub collection_id: i64,
    pub path: String,
    pub title: Option<String>,
    pub kind: String,
    pub page_count: Option<i64>,
    pub text_bytes: i64,
}

pub fn doc_brief(conn: &Connection, document_id: i64) -> Result<DocBrief> {
    conn.query_row(
        "SELECT id, collection_id, path, title, kind, page_count, COALESCE(text_bytes, 0) FROM documents WHERE id = ?1",
        [document_id],
        |r| {
            Ok(DocBrief {
                id: r.get(0)?,
                collection_id: r.get(1)?,
                path: r.get(2)?,
                title: r.get(3)?,
                kind: r.get(4)?,
                page_count: r.get(5)?,
                text_bytes: r.get(6)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("document {document_id}")))
}

// ---------------------------------------------------------------- read

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum ReadTarget {
    /// An `shelf://` reference from search, grep, outline or verify.
    Ref { reference: String },
    /// A byte range of a document's text; `end` defaults to the end.
    Bytes {
        document_id: i64,
        start: u64,
        end: Option<u64>,
    },
    /// A page range (PDF); `last` defaults to `first`.
    Pages {
        document_id: i64,
        first: u32,
        last: Option<u32>,
    },
    /// One outline section.
    Section { section_id: i64 },
}

#[derive(Debug, Clone)]
pub struct ReadRequest {
    pub target: ReadTarget,
    /// Extra bytes of context on each side.
    pub context_bytes: u64,
    /// Cap on returned text; the response says how to continue.
    pub max_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadResponse {
    #[serde(rename = "ref")]
    pub reference: String,
    pub document: DocBrief,
    pub byte_start: u64,
    pub byte_end: u64,
    pub page_start: Option<u32>,
    pub page_end: Option<u32>,
    pub text: String,
    pub truncated: bool,
    /// Reference to read next when `truncated`.
    pub next: Option<String>,
}

pub fn read(conn: &Connection, req: &ReadRequest) -> Result<ReadResponse> {
    let (document_id, start, end) = resolve_target(conn, &req.target)?;
    let doc = doc_brief(conn, document_id)?;
    let len = doc.text_bytes as u64;
    let start = start.saturating_sub(req.context_bytes).min(len);
    let mut end = end.unwrap_or(len).saturating_add(req.context_bytes).min(len).max(start);
    let max = req.max_bytes.max(256);
    let truncated = end - start > max;
    if truncated {
        end = start + max;
    }
    let (mut text, start, mut end) = text_range(conn, document_id, start, end)?;
    if truncated && let Some(nl) = text.rfind('\n').filter(|&nl| nl + 1 >= text.len() * 4 / 5) {
        // End on a line break when one is close to the cut.
        text.truncate(nl + 1);
        end = start + text.len() as u64;
    }
    let page_start = page_of(conn, document_id, start)?;
    let page_end = page_of(conn, document_id, end.saturating_sub(1).max(start))?;
    let reference = Ref {
        collection_id: doc.collection_id,
        document_id,
        page: page_start,
        start,
        end,
    }
    .to_string();
    let next = (truncated && end < len).then(|| {
        let next_page = page_of(conn, document_id, end).ok().flatten();
        Ref {
            collection_id: doc.collection_id,
            document_id,
            page: next_page,
            start: end,
            end: len,
        }
        .to_string()
    });
    Ok(ReadResponse {
        reference,
        document: doc,
        byte_start: start,
        byte_end: end,
        page_start,
        page_end,
        text,
        truncated,
        next,
    })
}

fn resolve_target(conn: &Connection, target: &ReadTarget) -> Result<(i64, u64, Option<u64>)> {
    match target {
        ReadTarget::Ref { reference } => {
            let r: Ref = reference.parse()?;
            let doc = doc_brief(conn, r.document_id)?;
            if doc.collection_id != r.collection_id {
                return Err(Error::NotFound(format!(
                    "{reference} (document {} is in another collection)",
                    r.document_id
                )));
            }
            Ok((r.document_id, r.start, Some(r.end)))
        }
        ReadTarget::Bytes {
            document_id,
            start,
            end,
        } => Ok((*document_id, *start, *end)),
        ReadTarget::Pages {
            document_id,
            first,
            last,
        } => {
            let last = last.unwrap_or(*first);
            let range: Option<(Option<i64>, Option<i64>)> = conn
                .query_row(
                    "SELECT MIN(byte_start), MAX(byte_end) FROM pages WHERE document_id = ?1 AND page_no BETWEEN ?2 AND ?3",
                    params![document_id, first, last],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match range {
                Some((Some(s), Some(e))) => Ok((*document_id, s as u64, Some(e as u64))),
                _ => Err(Error::NotFound(format!(
                    "pages {first}-{last} of document {document_id}"
                ))),
            }
        }
        ReadTarget::Section { section_id } => conn
            .query_row(
                "SELECT document_id, byte_start, byte_end FROM sections WHERE id = ?1",
                [section_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)? as u64,
                        Some(r.get::<_, i64>(2)? as u64),
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("section {section_id}"))),
    }
}

/// Exact text of `[start, end)`, snapped inward to char boundaries.
pub(crate) fn text_range(conn: &Connection, document_id: i64, start: u64, end: u64) -> Result<(String, u64, u64)> {
    let mut stmt = conn.prepare_cached(
        "SELECT byte_start, text FROM chunks WHERE document_id = ?1 AND byte_end > ?2 AND byte_start < ?3 ORDER BY byte_start",
    )?;
    let mut rows = stmt.query(params![document_id, start as i64, end as i64])?;
    let mut buf = String::new();
    let mut base: Option<u64> = None;
    while let Some(row) = rows.next()? {
        let s: i64 = row.get(0)?;
        let t: String = row.get(1)?;
        base.get_or_insert(s as u64);
        buf.push_str(&t);
    }
    let Some(base) = base else {
        return Ok((String::new(), start, start));
    };
    let mut rel_start = (start.saturating_sub(base) as usize).min(buf.len());
    while !buf.is_char_boundary(rel_start) {
        rel_start += 1;
    }
    let rel_end = floor_char_boundary(&buf, (end.saturating_sub(base) as usize).min(buf.len())).max(rel_start);
    Ok((
        buf[rel_start..rel_end].to_string(),
        base + rel_start as u64,
        base + rel_end as u64,
    ))
}

/// Full extracted text of a document.
pub(crate) fn full_text(conn: &Connection, document_id: i64) -> Result<String> {
    let mut stmt = conn.prepare_cached("SELECT text FROM chunks WHERE document_id = ?1 ORDER BY seq")?;
    let mut rows = stmt.query([document_id])?;
    let mut buf = String::new();
    while let Some(row) = rows.next()? {
        buf.push_str(row.get_ref(0)?.as_str()?);
    }
    Ok(buf)
}

/// Page containing `offset` (PDF only).
pub(crate) fn page_of(conn: &Connection, document_id: i64, offset: u64) -> Result<Option<u32>> {
    Ok(conn
        .prepare_cached(
            "SELECT page_no FROM pages WHERE document_id = ?1 AND byte_start <= ?2 AND byte_end > ?2 ORDER BY page_no LIMIT 1",
        )?
        .query_row(params![document_id, offset as i64], |r| r.get(0))
        .optional()?)
}

fn page_spans(conn: &Connection, document_id: i64) -> Result<Vec<(u32, u64, u64)>> {
    let mut stmt =
        conn.prepare_cached("SELECT page_no, byte_start, byte_end FROM pages WHERE document_id = ?1 AND byte_end > byte_start ORDER BY byte_start")?;
    let rows = stmt.query_map([document_id], |r| {
        Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn page_in(spans: &[(u32, u64, u64)], offset: u64) -> Option<u32> {
    let i = spans.partition_point(|(_, s, _)| *s <= offset);
    i.checked_sub(1)
        .map(|i| spans[i])
        .filter(|(_, _, e)| offset < *e)
        .map(|(p, _, _)| p)
}

// ---------------------------------------------------------------- pages and provenance

/// One PDF page: its size in points and where its text came from.
#[derive(Debug, Clone, Serialize)]
pub struct PageInfo {
    pub page_no: u32,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub has_text: bool,
    /// Image-only page (a scan): needs OCR to be searchable.
    pub has_images: bool,
    /// The page's text was recognized by OCR.
    pub ocr: bool,
    pub byte_start: u64,
    pub byte_end: u64,
}

fn page_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PageInfo> {
    Ok(PageInfo {
        page_no: r.get(0)?,
        width: r.get(1)?,
        height: r.get(2)?,
        has_text: r.get(3)?,
        has_images: r.get(4)?,
        ocr: r.get(5)?,
        byte_start: r.get::<_, i64>(6)? as u64,
        byte_end: r.get::<_, i64>(7)? as u64,
    })
}

const PAGE_COLUMNS: &str = "page_no, width, height, has_text, has_images, ocr, byte_start, byte_end";

/// Every page of a document (empty for text and Markdown files).
pub fn pages(conn: &Connection, document_id: i64) -> Result<Vec<PageInfo>> {
    doc_brief(conn, document_id)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {PAGE_COLUMNS} FROM pages WHERE document_id = ?1 ORDER BY page_no"
    ))?;
    let rows = stmt.query_map([document_id], page_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Where a span of a document comes from, for citation displays.
#[derive(Debug, Clone, Serialize)]
pub struct Citation {
    pub document: DocBrief,
    /// Section titles from the outermost to the innermost containing the span.
    pub section_path: Vec<String>,
    /// Pages the span touches.
    pub pages: Vec<PageInfo>,
    /// Bounding boxes of the chunks covering the span (PDF only):
    /// `[page, x0, y0, x1, y1]` in PDF points, origin bottom-left. Chunk-level,
    /// so a box can be larger than the span itself.
    pub boxes: Vec<[f32; 5]>,
    /// Some of the span's text was recognized by OCR.
    pub ocr: bool,
}

pub fn citation(conn: &Connection, document_id: i64, start: u64, end: u64) -> Result<Citation> {
    let document = doc_brief(conn, document_id)?;
    // An empty span still points at a position.
    let end = end.max(start + 1);

    let mut section_path = Vec::new();
    let innermost: Option<i64> = conn
        .query_row(
            "SELECT id FROM sections WHERE document_id = ?1 AND byte_start <= ?2 AND byte_end > ?2
             ORDER BY level DESC, byte_start DESC LIMIT 1",
            params![document_id, start as i64],
            |r| r.get(0),
        )
        .optional()?;
    let mut next = innermost;
    while let Some(id) = next {
        let (title, parent): (String, Option<i64>) =
            conn.query_row("SELECT title, parent_id FROM sections WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        section_path.push(title);
        next = parent;
    }
    section_path.reverse();

    let pages: Vec<PageInfo> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT {PAGE_COLUMNS} FROM pages WHERE document_id = ?1 AND byte_start < ?3 AND byte_end > ?2 ORDER BY page_no"
        ))?;
        stmt.query_map(params![document_id, start as i64, end as i64], page_row)?
            .collect::<rusqlite::Result<_>>()?
    };

    let mut boxes = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT boxes FROM chunks WHERE document_id = ?1 AND byte_start < ?3 AND byte_end > ?2 AND boxes IS NOT NULL ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![document_id, start as i64, end as i64])?;
        while let Some(row) = rows.next()? {
            let json: String = row.get(0)?;
            if let Ok(rows) = serde_json::from_str::<Vec<[f32; 5]>>(&json) {
                boxes.extend(rows);
            }
        }
    }
    let ocr = pages.iter().any(|p| p.ocr);
    Ok(Citation {
        document,
        section_path,
        pages,
        boxes,
        ocr,
    })
}

/// The file behind a document, for showing the original (e.g. rendering a PDF
/// page). Only paths in the catalog are returned, and only when they still lie
/// within the source they were linked through.
pub fn document_file(conn: &Connection, document_id: i64) -> Result<(std::path::PathBuf, String)> {
    let (path, kind, source): (String, String, String) = conn
        .query_row(
            "SELECT d.path, d.kind, s.path FROM documents d JOIN sources s ON s.id = d.source_id WHERE d.id = ?1",
            [document_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("document {document_id}")))?;
    let path = std::path::PathBuf::from(path);
    if !path.starts_with(&source) {
        return Err(Error::InvalidInput(format!(
            "document {document_id} is not inside its source"
        )));
    }
    Ok((path, kind))
}

// ---------------------------------------------------------------- outline

#[derive(Debug, Clone, Serialize)]
pub struct OutlineEntry {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub level: u8,
    pub title: String,
    pub page_start: Option<u32>,
    pub page_end: Option<u32>,
    pub byte_start: u64,
    pub byte_end: u64,
    #[serde(rename = "ref")]
    pub reference: String,
    /// HTML: the heading's id, so `file://…#anchor` opens the spot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutlineResponse {
    pub document: DocBrief,
    pub sections: Vec<OutlineEntry>,
}

pub fn outline(conn: &Connection, document_id: i64) -> Result<OutlineResponse> {
    let document = doc_brief(conn, document_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, parent_id, level, title, page_start, page_end, byte_start, byte_end, anchor FROM sections WHERE document_id = ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map([document_id], |r| {
        let page_start: Option<u32> = r.get(4)?;
        let byte_start = r.get::<_, i64>(6)? as u64;
        let byte_end = r.get::<_, i64>(7)? as u64;
        Ok(OutlineEntry {
            id: r.get(0)?,
            parent_id: r.get(1)?,
            level: r.get(2)?,
            title: r.get(3)?,
            page_start,
            page_end: r.get(5)?,
            byte_start,
            byte_end,
            reference: Ref {
                collection_id: document.collection_id,
                document_id,
                page: page_start,
                start: byte_start,
                end: byte_end,
            }
            .to_string(),
            anchor: r.get(8)?,
        })
    })?;
    let sections = rows.collect::<rusqlite::Result<_>>()?;
    Ok(OutlineResponse { document, sections })
}

// ---------------------------------------------------------------- grep

#[derive(Debug, Clone)]
pub struct GrepRequest {
    pub pattern: String,
    /// Treat the pattern as a literal string, not a regex.
    pub literal: bool,
    pub ignore_case: bool,
    pub collection_id: Option<i64>,
    pub document_id: Option<i64>,
    pub context_lines: usize,
    pub max_matches: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct GrepMatch {
    /// Points at the matched text itself.
    #[serde(rename = "ref")]
    pub reference: String,
    pub document_id: i64,
    pub path: String,
    pub line_number: u64,
    pub page: Option<u32>,
    pub line: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GrepResponse {
    pub matches: Vec<GrepMatch>,
    pub truncated: bool,
    pub documents_searched: usize,
}

const GREP_LINE_DISPLAY: usize = 400;

pub fn grep(conn: &Connection, req: &GrepRequest) -> Result<GrepResponse> {
    let pattern = if req.literal {
        regex::escape(&req.pattern)
    } else {
        req.pattern.clone()
    };
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(req.ignore_case)
        .size_limit(10 * 1024 * 1024)
        .build()
        .map_err(|e| Error::InvalidInput(format!("invalid pattern: {e}")))?;
    let context = req.context_lines.min(10);
    let max = req.max_matches.clamp(1, 1000);

    let docs: Vec<(i64, i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, collection_id, path FROM documents
             WHERE status = 'indexed' AND (?1 IS NULL OR collection_id = ?1) AND (?2 IS NULL OR id = ?2) ORDER BY path",
        )?;
        stmt.query_map(params![req.collection_id, req.document_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?
    };

    let mut out = GrepResponse {
        matches: Vec::new(),
        truncated: false,
        documents_searched: 0,
    };
    for (document_id, collection_id, path) in docs {
        out.documents_searched += 1;
        let spans = page_spans(conn, document_id)?;
        let mut state = GrepState {
            ring: VecDeque::new(),
            open: Vec::new(),
            line_no: 0,
        };
        let mut on_line = |line: &str, line_start: u64, out: &mut GrepResponse| -> bool {
            state.line_no += 1;
            let shown = display_line(line, None);
            for (idx, left) in state.open.iter_mut() {
                out.matches[*idx].after.push(shown.clone());
                *left -= 1;
            }
            state.open.retain(|(_, left)| *left > 0);
            if out.matches.len() < max
                && let Some(m) = re.find(line)
            {
                let start = line_start + m.start() as u64;
                out.matches.push(GrepMatch {
                    reference: Ref {
                        collection_id,
                        document_id,
                        page: page_in(&spans, start),
                        start,
                        end: line_start + m.end() as u64,
                    }
                    .to_string(),
                    document_id,
                    path: path.clone(),
                    line_number: state.line_no,
                    page: page_in(&spans, start),
                    line: display_line(line, Some((m.start(), m.end()))),
                    before: state.ring.iter().cloned().collect(),
                    after: Vec::new(),
                });
                if context > 0 {
                    state.open.push((out.matches.len() - 1, context));
                }
            }
            if context > 0 {
                state.ring.push_back(shown);
                if state.ring.len() > context {
                    state.ring.pop_front();
                }
            }
            // Keep going while matches still need trailing context.
            out.matches.len() < max || !state.open.is_empty()
        };

        let mut stmt = conn.prepare_cached("SELECT text FROM chunks WHERE document_id = ?1 ORDER BY seq")?;
        let mut rows = stmt.query([document_id])?;
        let mut carry = String::new();
        let mut pos: u64 = 0;
        let mut keep_going = true;
        'chunks: while let Some(row) = rows.next()? {
            let mut s = row.get_ref(0)?.as_str()?;
            while let Some(nl) = s.find('\n') {
                carry.push_str(&s[..nl]);
                let line = carry.strip_suffix('\r').unwrap_or(&carry);
                keep_going = on_line(line, pos, &mut out);
                pos += carry.len() as u64 + 1;
                carry.clear();
                s = &s[nl + 1..];
                if !keep_going {
                    break 'chunks;
                }
            }
            carry.push_str(s);
        }
        if keep_going && !carry.is_empty() {
            on_line(&carry, pos, &mut out);
        }
        if out.matches.len() >= max {
            out.truncated = true;
            break;
        }
    }
    Ok(out)
}

struct GrepState {
    ring: VecDeque<String>,
    open: Vec<(usize, usize)>,
    line_no: u64,
}

fn display_line(line: &str, m: Option<(usize, usize)>) -> String {
    if line.len() <= GREP_LINE_DISPLAY {
        return line.to_string();
    }
    let (ms, me) = m.unwrap_or((0, 0));
    let start = floor_char_boundary(line, ms.saturating_sub(GREP_LINE_DISPLAY / 3));
    let end = floor_char_boundary(line, (me + GREP_LINE_DISPLAY * 2 / 3).min(line.len()));
    let mut s = String::new();
    if start > 0 {
        s.push('…');
    }
    s.push_str(&line[start..end]);
    if end < line.len() {
        s.push('…');
    }
    s
}

// ---------------------------------------------------------------- verify_quote

#[derive(Debug, Clone)]
pub struct VerifyRequest {
    pub quote: String,
    pub collection_id: Option<i64>,
    pub document_id: Option<i64>,
    pub max_locations: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    /// Byte-for-byte.
    Exact,
    /// Same text after normalizing whitespace, ligatures, quotes/dashes and
    /// hyphenation at line breaks.
    Normalized,
    /// As `Normalized`, ignoring case.
    CaseInsensitive,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuoteLocation {
    #[serde(rename = "ref")]
    pub reference: String,
    pub document_id: i64,
    pub path: String,
    pub page_start: Option<u32>,
    pub page_end: Option<u32>,
    pub byte_start: u64,
    pub byte_end: u64,
    /// The source text at that location, verbatim.
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyResponse {
    pub found: bool,
    pub match_kind: Option<MatchKind>,
    pub locations: Vec<QuoteLocation>,
    pub documents_checked: usize,
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]{3,}").expect("valid regex"));
const MAX_VERIFY_DOCS: usize = 200;

pub fn verify_quote(conn: &Connection, req: &VerifyRequest) -> Result<VerifyResponse> {
    let quote = req.quote.trim();
    if quote.is_empty() {
        return Err(Error::InvalidInput("quote is empty".into()));
    }
    let max = req.max_locations.clamp(1, 50);
    let candidates = candidate_documents(conn, quote, req)?;
    let mut response = VerifyResponse {
        found: false,
        match_kind: None,
        locations: Vec::new(),
        documents_checked: 0,
    };

    let (norm_quote, _) = normalize(quote, false);
    let (lower_quote, _) = normalize(quote, true);
    let (norm_quote, lower_quote) = (norm_quote.trim().to_string(), lower_quote.trim().to_string());

    for kind in [MatchKind::Exact, MatchKind::Normalized, MatchKind::CaseInsensitive] {
        response.documents_checked = 0;
        for &(document_id, collection_id, ref path) in &candidates {
            response.documents_checked += 1;
            let text = full_text(conn, document_id)?;
            let spans: Vec<(u64, u64)> = match kind {
                MatchKind::Exact => text
                    .match_indices(quote)
                    .map(|(i, m)| (i as u64, (i + m.len()) as u64))
                    .take(max)
                    .collect(),
                MatchKind::Normalized | MatchKind::CaseInsensitive => {
                    let lower = kind == MatchKind::CaseInsensitive;
                    let (hay, map) = normalize(&text, lower);
                    let needle = if lower { &lower_quote } else { &norm_quote };
                    if needle.is_empty() {
                        Vec::new()
                    } else {
                        hay.match_indices(needle.as_str())
                            .take(max)
                            .map(|(i, m)| (map[i].0 as u64, map[i + m.len() - 1].1 as u64))
                            .collect()
                    }
                }
            };
            let spans_pages = page_spans(conn, document_id)?;
            for (start, end) in spans {
                if response.locations.len() >= max {
                    break;
                }
                let page_start = page_in(&spans_pages, start);
                response.locations.push(QuoteLocation {
                    reference: Ref {
                        collection_id,
                        document_id,
                        page: page_start,
                        start,
                        end,
                    }
                    .to_string(),
                    document_id,
                    path: path.clone(),
                    page_start,
                    page_end: page_in(&spans_pages, end.saturating_sub(1)),
                    byte_start: start,
                    byte_end: end,
                    text: text[start as usize..end as usize].to_string(),
                });
            }
        }
        if !response.locations.is_empty() {
            response.found = true;
            response.match_kind = Some(kind);
            break;
        }
    }
    Ok(response)
}

/// Documents that could contain the quote: those whose trigram index has its
/// longest words. Falls back to every document in scope.
fn candidate_documents(conn: &Connection, quote: &str, req: &VerifyRequest) -> Result<Vec<(i64, i64, String)>> {
    let scope = |ids: Option<&BTreeSet<i64>>| -> Result<Vec<(i64, i64, String)>> {
        let mut stmt = conn.prepare(
            "SELECT id, collection_id, path FROM documents
             WHERE status = 'indexed' AND (?1 IS NULL OR collection_id = ?1) AND (?2 IS NULL OR id = ?2) ORDER BY path",
        )?;
        let rows = stmt.query_map(params![req.collection_id, req.document_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        let mut all: Vec<(i64, i64, String)> = rows.collect::<rusqlite::Result<_>>()?;
        if let Some(ids) = ids {
            all.retain(|(id, _, _)| ids.contains(id));
        }
        all.truncate(MAX_VERIFY_DOCS);
        Ok(all)
    };
    if req.document_id.is_some() {
        return scope(None);
    }
    let (lower, _) = normalize(quote, true);
    let mut tokens: Vec<&str> = TOKEN.find_iter(&lower).map(|m| m.as_str()).collect();
    tokens.sort_by_key(|t| std::cmp::Reverse(t.len()));
    tokens.dedup();
    let mut ids: Option<BTreeSet<i64>> = None;
    for token in tokens.into_iter().take(2) {
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT c.document_id FROM chunks_trigram JOIN chunks c ON c.id = chunks_trigram.rowid
             JOIN documents d ON d.id = c.document_id
             WHERE chunks_trigram MATCH ?1 AND (?2 IS NULL OR d.collection_id = ?2) LIMIT 1000",
        )?;
        let found: BTreeSet<i64> = stmt
            .query_map(
                params![format!("\"{}\"", token.replace('"', "\"\"")), req.collection_id],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<_>>()?;
        ids = Some(match ids {
            Some(prev) => prev.intersection(&found).copied().collect(),
            None => found,
        });
    }
    match ids {
        Some(ids) if !ids.is_empty() => scope(Some(&ids)),
        // No usable words, or words split by hyphenation: check everything in scope.
        _ => scope(None),
    }
}

/// Normalize text for quote matching. Returns the normalized string and, for
/// each of its bytes, the (start, end) byte span of the source character(s)
/// it came from.
pub(crate) fn normalize(text: &str, lowercase: bool) -> (String, Vec<(u32, u32)>) {
    let mut out = String::with_capacity(text.len());
    let mut map: Vec<(u32, u32)> = Vec::with_capacity(text.len());
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    let mut pending_space: Option<(u32, u32)> = None;
    let push = |out: &mut String, map: &mut Vec<(u32, u32)>, s: &str, span: (u32, u32)| {
        out.push_str(s);
        map.extend(std::iter::repeat_n(span, s.len()));
    };
    while i < chars.len() {
        let (pos, c) = chars[i];
        let end = chars.get(i + 1).map_or(text.len(), |(p, _)| *p);
        let span = (pos as u32, end as u32);
        // Hyphenation across a line break: "exam-\nple" -> "example".
        if c == '-' || c == '\u{2010}' {
            let mut j = i + 1;
            let mut saw_newline = false;
            while j < chars.len() && chars[j].1.is_whitespace() {
                saw_newline |= chars[j].1 == '\n';
                j += 1;
            }
            if saw_newline && j < chars.len() && chars[j].1.is_lowercase() && i > 0 && chars[i - 1].1.is_alphabetic() {
                i = j;
                continue;
            }
        }
        if c.is_whitespace() || c == '\u{00A0}' {
            pending_space.get_or_insert(span);
            i += 1;
            continue;
        }
        if c == '\u{00AD}' {
            i += 1; // soft hyphen
            continue;
        }
        if let Some(space) = pending_space.take()
            && !out.is_empty()
        {
            push(&mut out, &mut map, " ", space);
        }
        let mapped: Option<&str> = match c {
            'ﬁ' => Some("fi"),
            'ﬂ' => Some("fl"),
            'ﬀ' => Some("ff"),
            'ﬃ' => Some("ffi"),
            'ﬄ' => Some("ffl"),
            '‘' | '’' | '‚' | '‛' | '′' => Some("'"),
            '“' | '”' | '„' | '‟' | '″' => Some("\""),
            '–' | '—' | '−' | '‐' | '‑' => Some("-"),
            '…' => Some("..."),
            _ => None,
        };
        match (mapped, lowercase) {
            (Some(s), _) => push(&mut out, &mut map, s, span),
            (None, true) => {
                let mut buf = [0u8; 4];
                for lc in c.to_lowercase() {
                    push(&mut out, &mut map, lc.encode_utf8(&mut buf), span);
                }
            }
            (None, false) => {
                let mut buf = [0u8; 4];
                push(&mut out, &mut map, c.encode_utf8(&mut buf), span);
            }
        }
        i += 1;
    }
    (out, map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_maps_back_to_source() {
        let src = "The  ﬁnal\n“agree-\nment” — signed";
        let (norm, map) = normalize(src, false);
        assert_eq!(norm, "The final \"agreement\" - signed");
        let i = norm.find("agreement").unwrap();
        let (s, e) = (map[i].0 as usize, map[i + "agreement".len() - 1].1 as usize);
        assert_eq!(&src[s..e], "agree-\nment");
        let (lower, _) = normalize("ÉCOLE Normale", true);
        assert_eq!(lower, "école normale");
    }

    #[test]
    fn display_line_windows_long_lines() {
        let line = format!("{}NEEDLE{}", "a".repeat(1000), "b".repeat(1000));
        let start = line.find("NEEDLE").unwrap();
        let shown = display_line(&line, Some((start, start + 6)));
        assert!(shown.contains("NEEDLE") && shown.starts_with('…') && shown.ends_with('…'));
        assert!(shown.len() < 600);
    }
}
