//! Shared output for formats whose text we lay out ourselves (Word,
//! spreadsheets, CSV, then PowerPoint and HTML): headings, text and tables
//! in, blocks out. The blocks' concatenation is the document's extracted text,
//! as for every parser; references point into it.
//!
//! [`Emitter`] streams: items go to the sink as they are pushed, so a
//! million-row sheet is never held whole. Tables written as [`Item::Table`]
//! put one row per line, cells joined by ` | `, in groups that each repeat the
//! header row. (Spreadsheets write their own self-describing row lines and
//! push them as `Item::Text` with `BlockKind::Table`.)

use super::{Block, BlockKind, BlockSink, SectionStart};
use crate::error::Result;

/// Largest table block, header included; below the chunker's 3200-byte
/// maximum, so a row group is never cut in half.
pub(crate) const TABLE_BLOCK_BYTES: usize = 2000;

/// One structural piece of a document, in reading order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    /// Starts a section (outline entry) at this level, 1 = top.
    Heading { level: u8, text: String },
    /// Body text: a paragraph, list, code, a slide's text box, a row group.
    /// Leading indentation is kept; blank lines around it are dropped.
    Text {
        kind: BlockKind,
        text: String,
        /// See [`Block::label`].
        label: Option<String>,
    },
    /// Rows of cells. `header` repeats at the top of every row group.
    Table {
        header: Option<Vec<String>>,
        rows: Vec<Vec<String>>,
    },
}

impl Item {
    pub(crate) fn heading(level: u8, text: impl Into<String>) -> Self {
        Item::Heading {
            level: level.clamp(1, 6),
            text: text.into(),
        }
    }

    pub(crate) fn para(text: impl Into<String>) -> Self {
        Self::text(BlockKind::Paragraph, text)
    }

    pub(crate) fn text(kind: BlockKind, text: impl Into<String>) -> Self {
        Item::Text {
            kind,
            text: text.into(),
            label: None,
        }
    }

    pub(crate) fn with_label(mut self, l: impl Into<String>) -> Self {
        if let Item::Text { label, .. } = &mut self {
            *label = Some(l.into());
        }
        self
    }
}

/// Collapse runs of whitespace (including newlines) to single spaces.
pub(crate) fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Streams items to a sink as blocks.
pub(crate) struct Emitter<'a> {
    sink: &'a mut dyn BlockSink,
    page: Option<u32>,
}

impl<'a> Emitter<'a> {
    /// Begin the document (calls `sink.start`).
    pub(crate) fn start(sink: &'a mut dyn BlockSink, title: Option<&str>) -> Result<Self> {
        let title = title.map(squash).filter(|t| !t.is_empty());
        sink.start(title.as_deref())?;
        Ok(Self { sink, page: None })
    }

    /// Page for the blocks that follow (paged kinds, e.g. slides).
    pub(crate) fn set_page(&mut self, page: Option<u32>) {
        self.page = page;
    }

    pub(crate) fn sink(&mut self) -> &mut dyn BlockSink {
        &mut *self.sink
    }

    fn send(&mut self, mut block: Block) -> Result<()> {
        block.page = self.page;
        self.sink.block(block)
    }

    /// A heading that carries an anchor (HTML `id`) for links to its spot.
    pub(crate) fn push_heading_with_anchor(&mut self, level: u8, text: &str, anchor: Option<String>) -> Result<()> {
        let text = squash(text);
        if text.is_empty() {
            return Ok(());
        }
        let mut block = Block::new(BlockKind::Heading, format!("{text}\n\n"));
        block.sections.push(SectionStart {
            level: level.clamp(1, 6),
            title: text,
        });
        block.anchor = anchor.filter(|a| !a.is_empty());
        self.send(block)
    }

    pub(crate) fn push(&mut self, item: Item) -> Result<()> {
        match item {
            Item::Heading { level, text } => {
                let text = squash(&text);
                if text.is_empty() {
                    return Ok(());
                }
                let mut block = Block::new(BlockKind::Heading, format!("{text}\n\n"));
                block.sections.push(SectionStart { level, title: text });
                self.send(block)
            }
            Item::Text { kind, text, label } => {
                let Some(text) = tidy(&text) else { return Ok(()) };
                let mut block = Block::new(kind, format!("{text}\n\n"));
                block.label = label;
                self.send(block)
            }
            Item::Table { header, rows } => {
                for text in table_blocks(header, rows) {
                    self.send(Block::new(BlockKind::Table, text))?;
                }
                Ok(())
            }
        }
    }
}

/// Write `items` to `sink` as blocks, after `start(title)`.
#[cfg(test)]
pub(crate) fn emit(title: Option<&str>, items: Vec<Item>, sink: &mut dyn BlockSink) -> Result<()> {
    let mut e = Emitter::start(sink, title)?;
    for item in items {
        e.push(item)?;
    }
    Ok(())
}

/// Normalize line ends, drop blank lines around the text and trailing
/// whitespace; keep the first line's indentation. None when nothing is left.
fn tidy(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let first = lines.iter().position(|l| !l.is_empty())?;
    let last = lines.iter().rposition(|l| !l.is_empty())?;
    Some(lines[first..=last].join("\n"))
}

fn row_line(cells: &[String]) -> String {
    let cells: Vec<String> = cells.iter().map(|c| squash(c)).collect();
    let used = cells.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
    cells[..used].join(" | ")
}

/// Table rows as block texts: each group starts with the header line.
fn table_blocks(header: Option<Vec<String>>, rows: Vec<Vec<String>>) -> Vec<String> {
    let header = header.map(|h| row_line(&h)).filter(|h| !h.is_empty());
    let mut out = Vec::new();
    let mut cur = String::new();
    let start = |header: &Option<String>| header.as_ref().map_or(String::new(), |h| format!("{h}\n"));
    for row in &rows {
        let line = row_line(row);
        if line.is_empty() {
            continue;
        }
        let fresh = start(&header);
        if !cur.is_empty() && cur.len() > fresh.len() && cur.len() + line.len() + 1 > TABLE_BLOCK_BYTES {
            cur.push('\n');
            out.push(std::mem::take(&mut cur));
        }
        if cur.is_empty() {
            cur = fresh;
        }
        cur.push_str(&line);
        cur.push('\n');
    }
    if !cur.is_empty() && header.as_ref().is_none_or(|h| cur.len() > h.len() + 1) {
        cur.push('\n');
        out.push(cur);
    } else if out.is_empty()
        && let Some(h) = header
    {
        // A header with no rows is still content.
        out.push(format!("{h}\n\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::text::tests::Collect;

    #[test]
    fn headings_text_and_tables_become_blocks() {
        let mut c = Collect::default();
        emit(
            Some("  Annual   report "),
            vec![
                Item::heading(1, "Results"),
                Item::para("Revenue grew.\r\nMargins held.").with_label("3.2(a)"),
                Item::para("   "),
                Item::text(BlockKind::Code, "\n    indented()\n\tx  \n\n"),
                Item::Table {
                    header: Some(vec!["Year".into(), "Revenue".into(), String::new()]),
                    rows: vec![vec!["2024".into(), "12,300".into()], vec![String::new(), String::new()]],
                },
            ],
            &mut c,
        )
        .unwrap();
        assert_eq!(c.title.as_deref(), Some("Annual report"));
        let text: Vec<&str> = c.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            text,
            [
                "Results\n\n",
                "Revenue grew.\nMargins held.\n\n",
                "    indented()\n\tx\n\n",
                "Year | Revenue\n2024 | 12,300\n\n"
            ]
        );
        assert_eq!(c.blocks[0].sections[0].title, "Results");
        assert_eq!(c.blocks[1].label.as_deref(), Some("3.2(a)"));
    }

    #[test]
    fn long_tables_repeat_the_header_in_every_group() {
        let rows: Vec<Vec<String>> = (0..400).map(|i| vec![format!("row {i}"), "x".repeat(20)]).collect();
        let blocks = table_blocks(Some(vec!["Name".into(), "Value".into()]), rows);
        assert!(blocks.len() > 3);
        for b in &blocks {
            assert!(b.starts_with("Name | Value\n"), "{b:.40}");
            assert!(b.len() <= TABLE_BLOCK_BYTES + 2);
        }
        let joined: String = blocks.concat();
        assert!(joined.contains("row 0 |") && joined.contains("row 399 |"));
    }

    #[test]
    fn pages_are_stamped_on_blocks() {
        let mut c = Collect::default();
        let mut e = Emitter::start(&mut c, None).unwrap();
        e.set_page(Some(3));
        e.push(Item::para("on slide three")).unwrap();
        assert_eq!(c.blocks[0].page, Some(3));
    }
}
