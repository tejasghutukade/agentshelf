//! Parsers turn a file into a stream of [`Block`]s.
//!
//! Contract: the concatenation of all block texts, in order, *is* the
//! document's extracted text. Blocks carry their trailing separators
//! (newlines, blank lines), so no byte is dropped or invented. Byte offsets
//! used everywhere else are positions in that text.

use std::path::Path;

use serde::Serialize;

use crate::error::Result;

pub mod csv;
pub mod docx;
pub mod html;
pub mod markdown;
pub mod pdf;
pub mod pptx;
pub(crate) mod rich;
pub mod sheet;
pub mod text;
pub(crate) mod xml;

/// Supported document types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    Text,
    Markdown,
    Pdf,
    /// Word: .docx, .docm, .dotx, .dotm.
    Word,
    /// Excel and OpenDocument spreadsheets: .xlsx, .xlsm, .xlsb, .xls, .ods.
    Spreadsheet,
    /// Delimited text: .csv, .tsv.
    Csv,
    /// PowerPoint: .pptx, .pptm, .ppsx, .ppsm. Each slide is a page.
    Presentation,
    /// Web pages: .html, .htm, .xhtml, .xht.
    Html,
}

impl DocKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "txt" | "text" => Some(Self::Text),
            "md" | "markdown" => Some(Self::Markdown),
            "pdf" => Some(Self::Pdf),
            "docx" | "docm" | "dotx" | "dotm" => Some(Self::Word),
            "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => Some(Self::Spreadsheet),
            "csv" | "tsv" => Some(Self::Csv),
            "pptx" | "pptm" | "ppsx" | "ppsm" => Some(Self::Presentation),
            "html" | "htm" | "xhtml" | "xht" => Some(Self::Html),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Pdf => "pdf",
            Self::Word => "word",
            Self::Spreadsheet => "spreadsheet",
            Self::Csv => "csv",
            Self::Presentation => "presentation",
            Self::Html => "html",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "text" => Some(Self::Text),
            "markdown" => Some(Self::Markdown),
            "pdf" => Some(Self::Pdf),
            "word" => Some(Self::Word),
            "spreadsheet" => Some(Self::Spreadsheet),
            "csv" => Some(Self::Csv),
            "presentation" => Some(Self::Presentation),
            "html" => Some(Self::Html),
            _ => None,
        }
    }

    /// Whether the document has pages (rows in `pages`, `/pN` in references).
    pub fn is_paged(self) -> bool {
        matches!(self, Self::Pdf | Self::Presentation)
    }

    /// What a page is called when citing it: "slide" for presentations.
    pub fn page_word(self) -> &'static str {
        match self {
            Self::Presentation => "slide",
            _ => "p.",
        }
    }

    /// Bump when a parser's output changes, so existing documents re-index.
    pub fn parser_version(self) -> i64 {
        match self {
            Self::Text => 2,
            Self::Markdown => 3,
            Self::Pdf => 5,
            Self::Word => 1,
            Self::Spreadsheet => 1,
            Self::Csv => 1,
            Self::Presentation => 1,
            Self::Html => 1,
        }
    }
}

/// What a block is, structurally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Heading,
    Paragraph,
    Code,
    List,
    Table,
    Other,
}

/// A rectangle in PDF page space: points, origin at the bottom-left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn union(self, other: Rect) -> Rect {
        Rect {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    pub fn height(self) -> f32 {
        self.y1 - self.y0
    }
}

/// A section (outline entry) that starts at a block.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionStart {
    /// 1 = top level.
    pub level: u8,
    pub title: String,
}

/// One structural unit of a document, with its exact text.
#[derive(Debug, Clone)]
pub struct Block {
    pub kind: BlockKind,
    /// Exact text, including trailing separator whitespace.
    pub text: String,
    /// 1-based page number (PDF only).
    pub page: Option<u32>,
    /// Bounding box on `page` (PDF only).
    pub rect: Option<Rect>,
    /// Sections that begin at this block, outermost first.
    pub sections: Vec<SectionStart>,
    /// A locator added to the indexed heading of the chunk this block starts
    /// (a clause path like "3.2(a)", a table range): searchable and embedded,
    /// but never part of the text.
    pub label: Option<String>,
    /// Anchor (HTML `id`) of the innermost section starting at this block,
    /// so a link can open that spot.
    pub anchor: Option<String>,
}

impl Block {
    pub fn new(kind: BlockKind, text: String) -> Self {
        Self {
            kind,
            text,
            page: None,
            rect: None,
            sections: Vec::new(),
            label: None,
            anchor: None,
        }
    }
}

/// Per-page facts (PDF only).
#[derive(Debug, Clone, Copy)]
pub struct PageInfo {
    pub page: u32,
    pub width: f32,
    pub height: f32,
    pub has_text: bool,
    /// Whether the page contains images (only meaningful without text: a scan).
    pub has_images: bool,
    /// The page's text came from OCR.
    pub ocr: bool,
}

/// Extra inputs for parsing: OCR output already read for scanned pages.
#[derive(Debug, Default, Clone)]
pub struct ParseContext {
    /// PDF page number → raw OCR model output.
    pub ocr: std::collections::HashMap<u32, String>,
}

/// Receives a parser's output.
pub trait BlockSink {
    /// Called once, before any block, with the document title if known.
    fn start(&mut self, title: Option<&str>) -> Result<()>;
    /// Called for every block, in document order.
    fn block(&mut self, block: Block) -> Result<()>;
    /// Called when a page begins (PDF only), before its first block.
    fn page_start(&mut self, _page: u32) -> Result<()> {
        Ok(())
    }
    /// Called when a page ends (paged kinds), after its last block.
    fn page_end(&mut self, _info: PageInfo) -> Result<()> {
        Ok(())
    }
    /// Something users and agents should know about how the document was
    /// read (e.g. "has tracked changes: the accepted text is indexed").
    fn notice(&mut self, _message: &str) {}
}

/// Parse `path` as `kind`, streaming blocks into `sink`.
pub fn parse(kind: DocKind, path: &Path, ctx: &ParseContext, sink: &mut dyn BlockSink) -> Result<()> {
    match kind {
        DocKind::Text => text::parse(path, sink),
        DocKind::Markdown => markdown::parse(path, sink),
        DocKind::Pdf => pdf::parse(path, ctx, sink),
        DocKind::Word => docx::parse(path, sink),
        DocKind::Spreadsheet => sheet::parse(path, sink),
        DocKind::Csv => csv::parse(path, sink),
        DocKind::Presentation => pptx::parse(path, sink),
        DocKind::Html => html::parse(path, sink),
    }
}

/// Largest index `<= i` that is a char boundary of `s`.
pub(crate) fn floor_char_boundary(s: &str, i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    let mut i = i;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Pick a cut position in `s` at or before `limit` (bytes), preferring
/// paragraph breaks, then line breaks, then sentence ends, then whitespace.
/// Always returns a char boundary in `1..=s.len()` when `s` is non-empty.
pub(crate) fn best_cut(s: &str, limit: usize) -> usize {
    if s.len() <= limit {
        return s.len();
    }
    let limit = floor_char_boundary(s, limit.max(1));
    let window = &s[..limit];
    // Only accept a "nice" boundary if it keeps at least half the window.
    let min_keep = limit / 2;
    for pat in ["\n\n", "\n", ". ", "? ", "! ", "; ", " ", "\t"] {
        if let Some(pos) = window.rfind(pat) {
            let cut = pos + pat.len();
            if cut >= min_keep && cut > 0 {
                return cut;
            }
        }
    }
    if limit == 0 {
        // A single multi-byte char longer than the limit: take the whole char.
        let mut end = 1;
        while !s.is_char_boundary(end) {
            end += 1;
        }
        return end;
    }
    limit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_from_extension() {
        assert_eq!(DocKind::from_path(Path::new("a/B.PDF")), Some(DocKind::Pdf));
        assert_eq!(DocKind::from_path(Path::new("notes.md")), Some(DocKind::Markdown));
        assert_eq!(DocKind::from_path(Path::new("x.txt")), Some(DocKind::Text));
        assert_eq!(DocKind::from_path(Path::new("x.csv")), Some(DocKind::Csv));
        assert_eq!(DocKind::from_path(Path::new("Contract.DOCX")), Some(DocKind::Word));
        assert_eq!(DocKind::from_path(Path::new("model.xlsm")), Some(DocKind::Spreadsheet));
        assert_eq!(DocKind::from_path(Path::new("x.doc")), None);
        assert_eq!(DocKind::from_path(Path::new("deck.pptx")), Some(DocKind::Presentation));
        assert_eq!(DocKind::from_path(Path::new("page.HTM")), Some(DocKind::Html));
        assert!(DocKind::Presentation.is_paged() && !DocKind::Html.is_paged());
        for k in [
            DocKind::Text,
            DocKind::Markdown,
            DocKind::Pdf,
            DocKind::Word,
            DocKind::Spreadsheet,
            DocKind::Csv,
            DocKind::Presentation,
            DocKind::Html,
        ] {
            assert_eq!(DocKind::parse_str(k.as_str()), Some(k));
        }
        assert_eq!(DocKind::from_path(Path::new("noext")), None);
    }

    #[test]
    fn best_cut_prefers_boundaries_and_respects_chars() {
        let s = "First sentence here. Second sentence follows and goes on.";
        let cut = best_cut(s, 30);
        assert_eq!(&s[..cut], "First sentence here. ");
        let multi = "ééééé";
        let cut = best_cut(multi, 3);
        assert!(multi.is_char_boundary(cut) && cut > 0 && cut <= 3);
    }
}
