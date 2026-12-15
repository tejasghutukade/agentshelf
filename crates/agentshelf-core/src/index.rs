//! Writes a parsed document into the database: pages, sections (outline) and
//! chunks, inside the caller's transaction. Keyword indexes are maintained by
//! triggers on `chunks`.

use std::path::Path;

use rusqlite::{Transaction, params};

use crate::chunk::{ChunkConfig, ChunkDraft, Chunker};
use crate::error::Result;
use crate::parse::{self, Block, BlockSink, DocKind, PageInfo, ParseContext};

/// What indexing produced, for the `documents` row.
#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    pub title: Option<String>,
    pub page_count: Option<u32>,
    /// Pages without text that contain images (scans; need OCR).
    pub pages_without_text: Option<u32>,
    /// Pages without text and without images.
    pub blank_pages: Option<u32>,
    pub text_bytes: u64,
    pub chunk_count: u64,
    /// Notes from the parser for users and agents, joined.
    pub notice: Option<String>,
}

/// A chunk this large closes at a page start instead of running on.
const PAGE_BREAK_MIN_BYTES: usize = 600;

struct OpenSection {
    id: i64,
    level: u8,
    title: String,
}

struct Writer<'a> {
    tx: &'a Transaction<'a>,
    doc_id: i64,
    title: Option<String>,
    /// File name without extension; often carries identifiers the title lacks
    /// (e.g. `3M_2018_10K` vs a metadata title "10-K - 02/07/2019 - 3M Company").
    file_stem: String,
    offset: u64,
    chunker: Chunker,
    chunk_seq: i64,
    section_seq: i64,
    stack: Vec<OpenSection>,
    last_page: Option<u32>,
    page_start_offset: u64,
    page_count: u32,
    pages_without_text: u32,
    blank_pages: u32,
    is_paged: bool,
    /// A chunk this large closes when a page starts. Slides are units of
    /// their own (a citation names one slide), so for presentations any
    /// chunk closes; PDF pages only break chunks that already have some size.
    page_break_min: usize,
    /// Label of the first block in the open chunk.
    open_label: Option<String>,
    notices: Vec<String>,
}

/// Remove a document's derived rows (before re-indexing or on removal).
pub fn clear_document(tx: &Transaction, doc_id: i64) -> Result<()> {
    crate::vectors::clear_document(tx, doc_id)?;
    tx.execute("DELETE FROM chunks WHERE document_id = ?1", [doc_id])?;
    tx.execute("DELETE FROM sections WHERE document_id = ?1", [doc_id])?;
    tx.execute("DELETE FROM pages WHERE document_id = ?1", [doc_id])?;
    Ok(())
}

/// Parse `path` and write its structure and chunks for `doc_id`.
pub fn index_document(
    tx: &Transaction,
    doc_id: i64,
    kind: DocKind,
    path: &Path,
    fallback_title: &str,
) -> Result<IndexStats> {
    // Unchanged chunks keep their vectors: only edited text is embedded again.
    let saved = crate::vectors::save_document(tx, doc_id)?;
    clear_document(tx, doc_id)?;
    // Scanned pages that have been read by OCR contribute their text.
    let ctx = ParseContext {
        ocr: crate::ocr::cached_pages(tx, doc_id)?,
    };
    let mut writer = Writer {
        tx,
        doc_id,
        title: Some(fallback_title.to_string()),
        file_stem: fallback_title.to_string(),
        offset: 0,
        chunker: Chunker::new(ChunkConfig::default()),
        chunk_seq: 0,
        section_seq: 0,
        stack: Vec::new(),
        last_page: None,
        page_start_offset: 0,
        page_count: 0,
        pages_without_text: 0,
        blank_pages: 0,
        is_paged: kind.is_paged(),
        page_break_min: if kind == DocKind::Presentation {
            1
        } else {
            PAGE_BREAK_MIN_BYTES
        },
        open_label: None,
        notices: Vec::new(),
    };
    parse::parse(kind, path, &ctx, &mut writer)?;
    let stats = writer.finish()?;
    let kept = crate::vectors::restore_document(tx, doc_id, &saved)?;
    if kept > 0 {
        tracing::debug!(doc_id, kept, "kept vectors of unchanged chunks");
    }
    Ok(stats)
}

impl Writer<'_> {
    fn heading(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        match &self.title {
            Some(t) if !t.eq_ignore_ascii_case(&self.file_stem) => parts.push(format!("{t} ({})", self.file_stem)),
            _ => parts.push(self.file_stem.clone()),
        }
        for (i, s) in self.stack.iter().enumerate() {
            // Skip a top section that just repeats the document title.
            let repeats_title = i == 0 && self.title.as_deref() == Some(s.title.as_str());
            if !repeats_title && parts.last() != Some(&s.title) {
                parts.push(s.title.clone());
            }
        }
        parts.join(" › ")
    }

    fn write_chunk(&mut self, chunk: ChunkDraft) -> Result<()> {
        let boxes = if chunk.boxes.is_empty() {
            None
        } else {
            let rows: Vec<[f32; 5]> = chunk
                .boxes
                .iter()
                .map(|(p, r)| [*p as f32, r.x0.round(), r.y0.round(), r.x1.round(), r.y1.round()])
                .collect();
            Some(serde_json::to_string(&rows).expect("boxes serialize"))
        };
        self.tx.prepare_cached(
            "INSERT INTO chunks (document_id, section_id, seq, byte_start, byte_end, page_start, page_end, heading, text, token_estimate, boxes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?
        .execute(params![
            self.doc_id,
            self.stack.last().map(|s| s.id),
            self.chunk_seq,
            chunk.byte_start as i64,
            chunk.byte_end as i64,
            chunk.page_start,
            chunk.page_end,
            match &self.open_label {
                Some(label) => format!("{} › {label}", self.heading()),
                None => self.heading(),
            },
            chunk.text,
            chunk.token_estimate(),
            boxes,
        ])?;
        self.chunk_seq += 1;
        Ok(())
    }

    fn close_sections(&mut self, min_level: u8) -> Result<()> {
        while self.stack.last().is_some_and(|s| s.level >= min_level) {
            let s = self.stack.pop().expect("checked");
            self.tx
                .prepare_cached("UPDATE sections SET byte_end = ?1, page_end = ?2 WHERE id = ?3")?
                .execute(params![self.offset as i64, self.last_page, s.id])?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<IndexStats> {
        if let Some(chunk) = self.chunker.finish() {
            self.write_chunk(chunk)?;
        }
        self.close_sections(0)?;
        Ok(IndexStats {
            title: self.title,
            page_count: self.is_paged.then_some(self.page_count),
            pages_without_text: self.is_paged.then_some(self.pages_without_text),
            blank_pages: self.is_paged.then_some(self.blank_pages),
            text_bytes: self.offset,
            chunk_count: self.chunk_seq as u64,
            notice: (!self.notices.is_empty()).then(|| self.notices.join(" ")),
        })
    }
}

impl BlockSink for Writer<'_> {
    fn start(&mut self, title: Option<&str>) -> Result<()> {
        if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
            self.title = Some(t.to_string());
        }
        Ok(())
    }

    fn block(&mut self, block: Block) -> Result<()> {
        if !block.sections.is_empty() {
            // The open chunk belongs to the old section: write it before the
            // outline changes. A chunk with no body yet (a heading) stays open
            // and joins the new section.
            if let Some(chunk) = self.chunker.close_for_section() {
                self.write_chunk(chunk)?;
            }
            for start in &block.sections {
                self.close_sections(start.level)?;
                let parent = self.stack.last().map(|s| s.id);
                self.tx
                    .prepare_cached(
                        "INSERT INTO sections (document_id, parent_id, seq, level, title, byte_start, byte_end, page_start, page_end, anchor)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?7, ?8)",
                    )?
                    .execute(params![
                        self.doc_id,
                        parent,
                        self.section_seq,
                        start.level,
                        start.title,
                        self.offset as i64,
                        block.page,
                        // The anchor belongs to the innermost section of the block.
                        if std::ptr::eq(start, block.sections.last().expect("non-empty")) {
                            block.anchor.as_deref()
                        } else {
                            None
                        }
                    ])?;
                self.section_seq += 1;
                self.stack.push(OpenSection {
                    id: self.tx.last_insert_rowid(),
                    level: start.level,
                    title: start.title.clone(),
                });
            }
        }
        if self.chunker.open_len() == 0 {
            self.open_label = block.label.clone();
        }
        for chunk in self.chunker.push(self.offset, &block) {
            self.write_chunk(chunk)?;
            // What stays open after a write starts inside this block.
            self.open_label = block.label.clone();
        }
        self.offset += block.text.len() as u64;
        if block.page.is_some() {
            self.last_page = block.page;
        }
        Ok(())
    }

    fn notice(&mut self, message: &str) {
        let m = message.trim();
        if !m.is_empty() && !self.notices.iter().any(|n| n == m) {
            self.notices.push(m.to_string());
        }
    }

    fn page_start(&mut self, _page: u32) -> Result<()> {
        // Pages are natural breaks in paged documents (a new statement or
        // exhibit often starts on a new page): close a chunk that already has
        // some size rather than run it across the page.
        if let Some(chunk) = self.chunker.close_if_at_least(self.page_break_min) {
            self.write_chunk(chunk)?;
        }
        self.page_start_offset = self.offset;
        Ok(())
    }

    fn page_end(&mut self, info: PageInfo) -> Result<()> {
        self.tx
            .prepare_cached(
                "INSERT INTO pages (document_id, page_no, byte_start, byte_end, width, height, has_text, has_images, ocr)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?
            .execute(params![
                self.doc_id,
                info.page,
                self.page_start_offset as i64,
                self.offset as i64,
                info.width,
                info.height,
                info.has_text,
                info.has_images,
                info.ocr
            ])?;
        self.page_count += 1;
        if !info.has_text {
            if info.has_images {
                self.pages_without_text += 1;
            } else {
                self.blank_pages += 1;
            }
        }
        self.last_page = Some(info.page);
        Ok(())
    }
}
