//! PDF parser for documents with a text layer, using PDFium.
//!
//! For each page we read characters with their positions and font sizes,
//! group them into lines and paragraphs, and detect structure:
//! - Sections come from the PDF's bookmarks when it has them; otherwise from
//!   lines set noticeably larger than the body text.
//! - Lines repeated on many pages (running headers and footers) are kept as
//!   text but never treated as headings.
//!
//! The extracted text is: each line, trailing spaces trimmed, followed by
//! "\n"; one extra "\n" after each page. Pages without a text layer produce no
//! text and are reported so OCR (M6) can fill them in.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use pdfium_render::prelude::*;

use super::text::MAX_BLOCK_BYTES;
use super::{Block, BlockKind, BlockSink, PageInfo, ParseContext, Rect, SectionStart};
use crate::error::{Error, Result};

const MAX_OUTLINE_DEPTH: u8 = 4;

struct Line {
    text: String,
    rect: Option<Rect>,
    /// Largest font size among visible characters.
    size: f32,
    heading: bool,
    sections: Vec<SectionStart>,
}

struct PageLines {
    page: u32,
    width: f32,
    height: f32,
    lines: Vec<Line>,
    has_images: bool,
    /// Blocks from OCR, for a scanned page that has been read.
    ocr_blocks: Option<Vec<Block>>,
}

/// A page-sized image: at least this share of the page area is covered by
/// images (logos and small graphics don't make a page "scanned").
const SCAN_COVERAGE: f32 = 0.25;

pub fn parse(path: &Path, ctx: &ParseContext, sink: &mut dyn BlockSink) -> Result<()> {
    crate::pdfium::get()?;
    let pdf_err = |e: PdfiumError| Error::Parse {
        path: path.to_path_buf(),
        message: describe(&e),
    };
    let doc = crate::pdfium::open(path).map_err(pdf_err)?;

    let title = doc
        .metadata()
        .get(PdfDocumentMetadataTagType::Title)
        .map(|t| t.value().trim().to_string())
        .filter(|t| is_meaningful_title(t));

    let mut size_hist: HashMap<i32, usize> = HashMap::new();
    let mut pages = Vec::new();
    for (index, page) in doc.pages().iter().enumerate() {
        let text = page.text().map_err(pdf_err)?;
        let lines = extract_lines(&text, &mut size_hist);
        // Without text, tell scanned pages (images, OCR-able) from blank ones.
        let (width, height) = (page.width().value, page.height().value);
        let has_images = lines.is_empty() && image_coverage(&page, width * height) >= SCAN_COVERAGE;
        let ocr_blocks = if lines.is_empty() {
            ctx.ocr
                .get(&(index as u32 + 1))
                .map(|raw| crate::ocr::blocks_for_page(raw, index as u32 + 1, width, height))
        } else {
            None
        };
        pages.push(PageLines {
            ocr_blocks,
            has_images,
            page: index as u32 + 1,
            width: page.width().value,
            height: page.height().value,
            lines,
        });
    }

    let furniture = repeated_lines(&pages);
    let bookmarks = collect_bookmarks(&doc);
    if bookmarks.is_empty() {
        mark_font_headings(&mut pages, &size_hist, &furniture);
    } else {
        attach_bookmarks(&mut pages, bookmarks);
    }

    sink.start(title.as_deref())?;
    for page in pages {
        emit_page(page, sink)?;
    }
    Ok(())
}

/// A readable message for PDFium failures.
fn describe(e: &PdfiumError) -> String {
    match e {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FormatError) => {
            "the file is damaged or incomplete (PDFium could not read its structure)".into()
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
            "the PDF is password-protected".into()
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::SecurityError) => {
            "the PDF's security settings prevent reading it".into()
        }
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FileError) => {
            "the file could not be opened".into()
        }
        other => format!("PDFium error: {other:?}"),
    }
}

/// PDF metadata titles are often leftovers from the authoring tool
/// ("PDF32000.book", "Microsoft Word - draft3.docx", "untitled").
fn is_meaningful_title(title: &str) -> bool {
    let lower = title.to_lowercase();
    let junk_ext = [
        ".book", ".doc", ".docx", ".indd", ".fm", ".pdf", ".qxd", ".qxp", ".pages", ".tex", ".dvi", ".ps", ".rtf",
        ".odt",
    ];
    title.chars().filter(|c| c.is_alphanumeric()).count() >= 3
        && !junk_ext.iter().any(|e| lower.ends_with(e))
        && !lower.starts_with("microsoft word")
        && !matches!(lower.as_str(), "untitled" | "title" | "document" | "no title")
}

fn extract_lines(text: &PdfPageText, size_hist: &mut HashMap<i32, usize>) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut rect: Option<Rect> = None;
    let mut size = 0f32;
    let mut sizes: Vec<f32> = Vec::new();

    let mut finish = |cur: &mut String, rect: &mut Option<Rect>, size: &mut f32, sizes: &mut Vec<f32>| {
        let trimmed = cur.trim_end();
        if !trimmed.trim_start().is_empty() {
            for s in sizes.iter() {
                *size_hist.entry(size_key(*s)).or_default() += 1;
            }
            lines.push(Line {
                text: trimmed.to_string(),
                rect: *rect,
                size: *size,
                heading: false,
                sections: Vec::new(),
            });
        }
        cur.clear();
        *rect = None;
        *size = 0.0;
        sizes.clear();
    };

    for ch in text.chars().iter() {
        let Some(c) = ch.unicode_char() else { continue };
        match c {
            '\r' => continue,
            '\n' => {
                finish(&mut cur, &mut rect, &mut size, &mut sizes);
                continue;
            }
            '\u{0}' => continue,
            _ => {}
        }
        if !c.is_whitespace() && !ch.is_generated().unwrap_or(false) {
            if let Ok(b) = ch.loose_bounds() {
                let r = Rect {
                    x0: b.left().value,
                    y0: b.bottom().value,
                    x1: b.right().value,
                    y1: b.top().value,
                };
                rect = Some(rect.map_or(r, |acc| acc.union(r)));
            }
            let s = ch.scaled_font_size().value;
            if s.is_finite() && s > 0.0 {
                size = size.max(s);
                sizes.push(s);
            }
        }
        cur.push(c);
    }
    finish(&mut cur, &mut rect, &mut size, &mut sizes);
    lines
}

/// Font sizes bucketed to half points.
fn size_key(size: f32) -> i32 {
    (size * 2.0).round() as i32
}

/// Normalized text of lines that repeat on many pages (headers, footers).
fn repeated_lines(pages: &[PageLines]) -> HashSet<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for page in pages {
        let mut seen = HashSet::new();
        for line in &page.lines {
            let key = furniture_key(&line.text);
            if !key.is_empty() && seen.insert(key.clone()) {
                *counts.entry(key).or_default() += 1;
            }
        }
    }
    let threshold = (pages.len() as f32 * 0.3).ceil().max(3.0) as usize;
    counts
        .into_iter()
        .filter(|(_, n)| *n >= threshold)
        .map(|(k, _)| k)
        .collect()
}

fn furniture_key(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_ascii_digit() && !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn mark_font_headings(pages: &mut [PageLines], size_hist: &HashMap<i32, usize>, furniture: &HashSet<String>) {
    let Some((&body_key, _)) = size_hist.iter().max_by_key(|(k, n)| (**n, -**k)) else {
        return;
    };
    let body = body_key as f32 / 2.0;
    let is_heading = |line: &Line| {
        let trimmed = line.text.trim();
        let len = trimmed.chars().count();
        // Real headings are short and don't read like sentences.
        let sentence_like = trimmed.ends_with(['.', ';', ':']) && trimmed.split_whitespace().count() > 6;
        line.size >= body * 1.18
            && (2..=100).contains(&len)
            && trimmed.split_whitespace().count() <= 16
            && !sentence_like
            && line.text.chars().any(char::is_alphabetic)
            && !line.text.trim_end().ends_with(',')
            && !furniture.contains(&furniture_key(&line.text))
    };
    let mut heading_keys: Vec<i32> = pages
        .iter()
        .flat_map(|p| p.lines.iter())
        .filter(|l| is_heading(l))
        .map(|l| size_key(l.size))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    heading_keys.sort_unstable_by(|a, b| b.cmp(a));
    let level_of = |key: i32| -> u8 {
        let rank = heading_keys.iter().position(|k| *k == key).unwrap_or(0);
        (rank as u8 + 1).min(MAX_OUTLINE_DEPTH)
    };
    for page in pages.iter_mut() {
        for line in page.lines.iter_mut() {
            if is_heading(line) {
                line.heading = true;
                line.sections.push(SectionStart {
                    level: level_of(size_key(line.size)),
                    title: line.text.trim().to_string(),
                });
            }
        }
    }
}

/// (level, title, 1-based page) for each bookmark, in document order.
///
/// Walks the tree itself: a bookmark's `parent()` is only known one level up
/// when it comes from pdfium-render's iterator.
fn collect_bookmarks(doc: &PdfDocument) -> Vec<(u8, String, u32)> {
    const MAX_BOOKMARKS: usize = 50_000; // guards against cyclic outlines
    fn walk(node: Option<PdfBookmark>, depth: u8, out: &mut Vec<(u8, String, u32)>, visited: &mut usize) {
        let mut cur = node;
        while let Some(bookmark) = cur {
            *visited += 1;
            if *visited > MAX_BOOKMARKS {
                return;
            }
            let title = bookmark.title().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
            let page = bookmark.destination().and_then(|d| d.page_index().ok());
            if let (Some(title), Some(page)) = (title, page) {
                out.push((depth, title, page as u32 + 1));
            }
            if depth < MAX_OUTLINE_DEPTH {
                walk(bookmark.first_child(), depth + 1, out, visited);
            }
            cur = bookmark.next_sibling();
        }
    }
    let mut out = Vec::new();
    let mut visited = 0;
    walk(doc.bookmarks().root(), 1, &mut out, &mut visited);
    out
}

fn attach_bookmarks(pages: &mut [PageLines], bookmarks: Vec<(u8, String, u32)>) {
    // Next line index to search from, per page, so repeated titles map in order.
    let mut cursor: HashMap<u32, usize> = HashMap::new();
    for (level, title, page_no) in bookmarks {
        // Find the page, or the next page that has text.
        let Some(page) = pages
            .iter_mut()
            .skip(page_no.saturating_sub(1) as usize)
            .find(|p| !p.lines.is_empty())
        else {
            continue;
        };
        let wanted = match_key(&title);
        let from = cursor.get(&page.page).copied().unwrap_or(0);
        let found = page.lines.iter().enumerate().skip(from).find(|(_, l)| {
            let have = match_key(&l.text);
            !have.is_empty() && (have.starts_with(&wanted) || wanted.starts_with(&have))
        });
        let index = match found {
            Some((i, _)) => {
                page.lines[i].heading = true;
                cursor.insert(page.page, i + 1);
                i
            }
            None => from.min(page.lines.len() - 1),
        };
        page.lines[index].sections.push(SectionStart { level, title });
    }
}

fn match_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Share of the page covered by images (overlaps counted once per image).
fn image_coverage(page: &PdfPage, page_area: f32) -> f32 {
    if page_area <= 0.0 {
        return 0.0;
    }
    let covered: f32 = page
        .objects()
        .iter()
        .filter(|o| o.object_type() == PdfPageObjectType::Image)
        .filter_map(|o| o.bounds().ok())
        .map(|b| (b.width().value * b.height().value).max(0.0))
        .sum();
    (covered / page_area).min(1.0)
}

fn emit_page(page: PageLines, sink: &mut dyn BlockSink) -> Result<()> {
    sink.page_start(page.page)?;
    if let Some(blocks) = page.ocr_blocks {
        let has_text = !blocks.is_empty();
        let count = blocks.len();
        for (i, mut block) in blocks.into_iter().enumerate() {
            if i + 1 == count {
                block.text.push('\n'); // page separator, like text pages
            }
            sink.block(block)?;
        }
        return sink.page_end(PageInfo {
            page: page.page,
            width: page.width,
            height: page.height,
            has_text,
            has_images: page.has_images,
            ocr: true,
        });
    }
    let has_text = !page.lines.is_empty();
    let mut current: Option<Block> = None;
    let mut prev: Option<(Option<Rect>, f32, bool)> = None; // (rect, size, heading)

    for line in page.lines {
        let breaks = match (&current, prev) {
            (None, _) | (_, None) => true,
            (Some(cur), Some((prev_rect, prev_size, prev_heading))) => {
                let size_change = (line.size - prev_size).abs() > prev_size.max(1.0) * 0.15;
                let gap = match (prev_rect, line.rect) {
                    (Some(p), Some(l)) => {
                        let lead = p.height().max(l.height()).max(1.0);
                        // Large vertical gap, or the text moved up (new column).
                        p.y0 - l.y1 > lead * 0.9 || l.y1 > p.y1 + 2.0
                    }
                    _ => false,
                };
                let merge_heading = line.heading && prev_heading && line.sections.len() == 1 && !gap && !size_change;
                if merge_heading {
                    false
                } else {
                    line.heading
                        || prev_heading
                        || !line.sections.is_empty()
                        || size_change
                        || gap
                        || cur.text.len() + line.text.len() > MAX_BLOCK_BYTES
                }
            }
        };

        if breaks {
            if let Some(block) = current.take() {
                sink.block(block)?;
            }
            let mut block = Block::new(
                if line.heading {
                    BlockKind::Heading
                } else {
                    BlockKind::Paragraph
                },
                String::new(),
            );
            block.page = Some(page.page);
            block.sections = line.sections.clone();
            current = Some(block);
        } else if line.heading
            && let Some(cur) = current.as_mut()
            && let (Some(last), Some(this)) = (cur.sections.last_mut(), line.sections.first())
        {
            // A heading wrapped over two lines: one section, one title.
            last.title.push(' ');
            last.title.push_str(&this.title);
        }

        let cur = current.as_mut().expect("block started above");
        cur.text.push_str(&line.text);
        cur.text.push('\n');
        if let Some(r) = line.rect {
            cur.rect = Some(cur.rect.map_or(r, |acc| acc.union(r)));
        }
        prev = Some((line.rect, line.size, line.heading));
    }

    if let Some(mut block) = current.take() {
        block.text.push('\n'); // page separator
        sink.block(block)?;
    }
    sink.page_end(PageInfo {
        page: page.page,
        width: page.width,
        height: page.height,
        has_text,
        has_images: page.has_images,
        ocr: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_tool_leftover_titles() {
        for junk in [
            "PDF32000.book",
            "Microsoft Word - draft3.docx",
            "untitled",
            "report.pdf",
            "x",
        ] {
            assert!(!is_meaningful_title(junk), "{junk}");
        }
        assert!(is_meaningful_title("Master Supply Agreement"));
    }
}
