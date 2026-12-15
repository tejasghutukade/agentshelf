//! OCR for scanned PDF pages.
//!
//! Pages with no text layer but a page-sized image are rendered and read by an
//! OCR model (Unlimited-OCR via llama.cpp, see `agentshelf-infer`). The model's
//! raw output is cached in `ocr_pages`; the document is then re-indexed so the
//! recognized text becomes searchable, with page numbers and bounding boxes.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::parse::{Block, BlockKind, Rect, SectionStart};

/// Reads the text of one page image.
pub trait OcrEngine: Send + Sync {
    fn model_id(&self) -> &str;
    /// `png` is the rendered page; returns the model's raw output.
    fn ocr_page(&self, png: &[u8]) -> Result<String>;
}

/// Width in pixels pages are rendered at for OCR.
pub const RENDER_WIDTH: i32 = 1024;

/// One block of OCR output: a label, a box on the 0–1000 grid, and its text.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrBlock {
    pub label: String,
    /// x0, y0, x1, y1 on a 0–1000 grid, origin top-left.
    pub bbox: [f32; 4],
    pub text: String,
}

static HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([a-z_]+) \[(\d+), (\d+), (\d+), (\d+)\]").expect("valid regex"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid regex"));

/// Parse the model's output (`label [x0, y0, x1, y1]text`, text possibly
/// continuing on following lines) into blocks.
pub fn parse_output(raw: &str) -> Vec<OcrBlock> {
    let mut blocks: Vec<OcrBlock> = Vec::new();
    for line in raw.lines() {
        if let Some(c) = HEADER.captures(line) {
            let n = |i: usize| c[i].parse::<f32>().unwrap_or(0.0);
            blocks.push(OcrBlock {
                label: c[1].to_string(),
                bbox: [n(2), n(3), n(4), n(5)],
                text: line[c.get(0).map_or(0, |m| m.end())..].to_string(),
            });
        } else if let Some(last) = blocks.last_mut() {
            last.text.push('\n');
            last.text.push_str(line);
        } else if !line.trim().is_empty() {
            // Output without any layout markup: keep it as plain text.
            blocks.push(OcrBlock {
                label: "text".into(),
                bbox: [0.0, 0.0, 1000.0, 1000.0],
                text: line.to_string(),
            });
        }
    }
    for b in &mut blocks {
        b.text = clean_text(&b.label, &b.text);
    }
    blocks.retain(|b| b.label != "image" && !b.text.trim().is_empty());
    drop_runaway_repeats(blocks)
}

/// Tables arrive as HTML; flatten to rows of ` | `-separated cells.
fn clean_text(label: &str, text: &str) -> String {
    let mut t = text.trim().to_string();
    if label == "table" || t.contains("<table") {
        t = t.replace("</tr>", "\n").replace("</td>", " | ").replace("</th>", " | ");
        t = TAG.replace_all(&t, "").into_owned();
        t = t
            .lines()
            .map(|l| l.trim().trim_end_matches('|').trim().to_string())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
    }
    t
}

/// OCR models sometimes loop, repeating one block endlessly: keep at most two
/// identical consecutive blocks.
fn drop_runaway_repeats(blocks: Vec<OcrBlock>) -> Vec<OcrBlock> {
    let mut out: Vec<OcrBlock> = Vec::with_capacity(blocks.len());
    let mut run = 0;
    for b in blocks {
        if out.last().is_some_and(|p| p.text == b.text) {
            run += 1;
            if run >= 2 {
                continue;
            }
        } else {
            run = 0;
        }
        out.push(b);
    }
    out
}

/// Turn a page's OCR output into parser blocks. Boxes are converted from the
/// model's 0–1000 grid (origin top-left) to PDF points (origin bottom-left).
pub fn blocks_for_page(raw: &str, page: u32, width: f32, height: f32) -> Vec<Block> {
    parse_output(raw)
        .into_iter()
        .map(|o| {
            let kind = match o.label.as_str() {
                "title" | "sub_title" => BlockKind::Heading,
                "table" => BlockKind::Table,
                _ => BlockKind::Paragraph,
            };
            let mut block = Block::new(kind, format!("{}\n", o.text.trim_end()));
            block.page = Some(page);
            block.rect = Some(Rect {
                x0: o.bbox[0] / 1000.0 * width,
                x1: o.bbox[2] / 1000.0 * width,
                y0: (1.0 - o.bbox[3] / 1000.0) * height,
                y1: (1.0 - o.bbox[1] / 1000.0) * height,
            });
            match o.label.as_str() {
                "title" => block.sections.push(SectionStart {
                    level: 1,
                    title: one_line(&o.text),
                }),
                "sub_title" => block.sections.push(SectionStart {
                    level: 2,
                    title: one_line(&o.text),
                }),
                _ => {}
            }
            block
        })
        .collect()
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Render a PDF page to PNG at [`RENDER_WIDTH`].
pub fn render_page_png(path: &Path, page_no: u32) -> Result<Vec<u8>> {
    use pdfium_render::prelude::*;
    let fail = |m: String| Error::Parse {
        path: path.to_path_buf(),
        message: m,
    };
    crate::pdfium::get()?;
    let doc = crate::pdfium::open(path).map_err(|e| fail(format!("{e:?}")))?;
    let page = doc
        .pages()
        .get(page_no as i32 - 1)
        .map_err(|e| fail(format!("page {page_no}: {e:?}")))?;
    let bitmap = page
        .render_with_config(
            &PdfRenderConfig::new()
                .set_target_width(RENDER_WIDTH)
                .set_maximum_height(RENDER_WIDTH * 2),
        )
        .map_err(|e| fail(format!("rendering page {page_no}: {e:?}")))?;
    let image = bitmap.as_image().map_err(|e| fail(format!("{e:?}")))?;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| fail(format!("encoding page {page_no}: {e}")))?;
    Ok(png)
}

/// Cached OCR output for a document: page number → raw model output.
pub fn cached_pages(conn: &Connection, document_id: i64) -> Result<std::collections::HashMap<u32, String>> {
    let mut stmt = conn.prepare_cached("SELECT page_no, raw FROM ocr_pages WHERE document_id = ?1")?;
    let rows = stmt.query_map([document_id], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, Serialize)]
pub struct OcrPending {
    pub document_id: i64,
    pub path: String,
    pub page_no: u32,
}

/// Scanned pages still to be read, optionally for one document.
pub fn pending(conn: &Connection, document_id: Option<i64>) -> Result<Vec<OcrPending>> {
    let mut stmt = conn.prepare(
        "SELECT p.document_id, d.path, p.page_no FROM pages p JOIN documents d ON d.id = p.document_id
         WHERE p.has_text = 0 AND p.has_images = 1 AND d.status = 'indexed' AND d.kind = 'pdf'
           AND (?1 IS NULL OR p.document_id = ?1)
           AND NOT EXISTS (SELECT 1 FROM ocr_pages o WHERE o.document_id = p.document_id AND o.page_no = p.page_no)
         ORDER BY p.document_id, p.page_no",
    )?;
    let rows = stmt.query_map([document_id], |r| {
        Ok(OcrPending {
            document_id: r.get(0)?,
            path: r.get(1)?,
            page_no: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct OcrProgress {
    pub pages_done: usize,
    pub pages_remaining: usize,
}

/// Read pending scanned pages and re-index the affected documents so the text
/// becomes searchable. Each page is saved as soon as it is read; stopping (or
/// a crash) loses nothing, and the next run continues.
pub fn run(
    conn: &Connection,
    engine: &dyn OcrEngine,
    document_id: Option<i64>,
    progress: &mut dyn FnMut(OcrProgress, &OcrPending),
    should_stop: &dyn Fn() -> bool,
) -> Result<OcrProgress> {
    let todo = pending(conn, document_id)?;
    let total = todo.len();
    let mut state = OcrProgress {
        pages_done: 0,
        pages_remaining: total,
    };
    let mut current: Option<i64> = None;
    let finish = |doc: i64| crate::ingest::reindex_document(conn, doc);
    for item in &todo {
        if should_stop() {
            break;
        }
        if current.is_some_and(|d| d != item.document_id) {
            finish(current.expect("checked"))?;
        }
        current = Some(item.document_id);
        let png = render_page_png(Path::new(&item.path), item.page_no)?;
        let raw = engine.ocr_page(&png)?;
        conn.execute(
            "INSERT OR REPLACE INTO ocr_pages (document_id, page_no, model, raw) VALUES (?1, ?2, ?3, ?4)",
            params![item.document_id, item.page_no, engine.model_id(), raw],
        )?;
        state.pages_done += 1;
        state.pages_remaining = total - state.pages_done;
        progress(state, item);
    }
    if let Some(d) = current {
        finish(d)?;
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "text [252, 130, 785, 145](c) Savings Plan Employer Discretionary Matching Contributions.
text [195, 155, 813, 221]For purposes of items (b) and (c), the Participant shall be deemed
to have made the maximum employee contribution.
image [472, 334, 862, 389]
sub_title [100, 400, 300, 420]Definitions
table [10, 500, 900, 600]<table><tr><td>Revenue</td><td>1,577</td></tr><tr><td>Cost</td><td>(300)</td></tr></table>
page_number [489, 747, 514, 758]-2-";

    #[test]
    fn parses_blocks_continuations_images_and_tables() {
        let blocks = parse_output(SAMPLE);
        let labels: Vec<_> = blocks.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(
            labels,
            ["text", "text", "sub_title", "table", "page_number"],
            "image blocks are dropped"
        );
        assert!(
            blocks[1].text.contains("deemed\nto have made"),
            "continuation lines join the block"
        );
        assert_eq!(blocks[3].text, "Revenue | 1,577\nCost | (300)");
        assert_eq!(blocks[0].bbox, [252.0, 130.0, 785.0, 145.0]);
    }

    #[test]
    fn boxes_convert_to_pdf_points() {
        let blocks = blocks_for_page("text [100, 200, 500, 300]Hello", 3, 600.0, 800.0);
        let r = blocks[0].rect.unwrap();
        assert_eq!((r.x0, r.x1), (60.0, 300.0));
        // 0-1000 grid is top-left origin: y 200..300 from the top = 800*(1-0.3)..800*(1-0.2).
        assert!((r.y0 - 560.0).abs() < 0.01 && (r.y1 - 640.0).abs() < 0.01, "{r:?}");
        assert_eq!(blocks[0].page, Some(3));
        assert!(blocks[0].text.ends_with('\n'));
    }

    #[test]
    fn titles_open_sections_and_plain_output_survives() {
        let blocks = blocks_for_page("title [0, 0, 500, 50]Annual   Report", 1, 600.0, 800.0);
        assert_eq!(
            blocks[0].sections[0],
            SectionStart {
                level: 1,
                title: "Annual Report".into()
            }
        );
        let plain = parse_output("just some text\nwithout markup");
        assert_eq!(plain.len(), 1);
        assert!(plain[0].text.contains("without markup"));
    }

    #[test]
    fn runaway_repeats_are_cut() {
        let raw: String = (0..50).map(|_| "text [0, 0, 100, 10]Same line again\n").collect();
        let blocks = parse_output(&raw);
        assert_eq!(blocks.len(), 2);
    }
}
