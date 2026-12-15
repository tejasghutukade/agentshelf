//! Row lines and row blocks, shared by spreadsheets and CSV.
//!
//! A row becomes one self-contained line, `Row 57: Region: EMEA | Q1: 1234.5`
//! (sheet row number, then a header label for every non-empty value), so a
//! snippet, a `read` or a quote always says which row and column a value is
//! from. Lines are packed into table blocks below the chunker's limit.

use crate::parse::BlockKind;
use crate::parse::rich::{Item, TABLE_BLOCK_BYTES};

/// A row line longer than this is split into slices that repeat the row
/// label (`Row 57 (cont.): …`), so every slice fits in a block.
pub(crate) const ROW_SLICE_BYTES: usize = 1800;

/// Spreadsheet column letters for a 0-based column: 0 → A, 26 → AA.
pub(crate) fn col_letter(col: u32) -> String {
    let mut n = col as u64 + 1;
    let mut out = Vec::new();
    while n > 0 {
        let r = ((n - 1) % 26) as u8;
        out.push(b'A' + r);
        n = (n - 1) / 26;
    }
    out.reverse();
    String::from_utf8(out).expect("ascii")
}

/// A1-style reference for 0-based column and 1-based row.
pub(crate) fn cell_ref(col: u32, row: u32) -> String {
    format!("{}{row}", col_letter(col))
}

/// `A3:F240` for 0-based columns and 1-based rows.
pub(crate) fn range_ref(first_col: u32, first_row: u32, last_col: u32, last_row: u32) -> String {
    format!("{}:{}", cell_ref(first_col, first_row), cell_ref(last_col, last_row))
}

/// Default label for a column without a header: `Col D`.
pub(crate) fn col_label(col: u32) -> String {
    format!("Col {}", col_letter(col))
}

/// The line(s) for one row: `Row {row}: label: value | label: value`.
/// `fields` are (label, value) pairs; an empty label writes the value alone.
/// Lines longer than [`ROW_SLICE_BYTES`] are split between fields (or inside
/// a very long value), each continuation starting `Row {row} (cont.): `.
pub(crate) fn row_lines(row: u32, fields: &[(&str, &str)]) -> Vec<String> {
    let prefix = format!("Row {row}: ");
    let cont = format!("Row {row} (cont.): ");
    let mut out = Vec::new();
    let mut cur = prefix.clone();
    let mut has_field = false;
    for (label, value) in fields {
        let piece = if label.is_empty() {
            (*value).to_string()
        } else {
            format!("{label}: {value}")
        };
        let sep = if has_field { " | " } else { "" };
        if cur.len() + sep.len() + piece.len() <= ROW_SLICE_BYTES {
            cur.push_str(sep);
            cur.push_str(&piece);
            has_field = true;
            continue;
        }
        // Doesn't fit: close the current slice (if it has anything) and start
        // a continuation; a piece longer than a whole slice is cut.
        if has_field {
            out.push(std::mem::replace(&mut cur, cont.clone()));
            has_field = false;
        }
        let mut rest = piece.as_str();
        loop {
            let room = ROW_SLICE_BYTES.saturating_sub(cur.len()).max(1);
            if rest.len() <= room {
                cur.push_str(rest);
                has_field = true;
                break;
            }
            let cut = crate::parse::best_cut(rest, room);
            cur.push_str(rest[..cut].trim_end());
            out.push(std::mem::replace(&mut cur, cont.clone()));
            rest = rest[cut..].trim_start();
            if rest.is_empty() {
                break;
            }
        }
    }
    if has_field {
        out.push(cur);
    }
    out
}

/// Packs row lines into table blocks of at most [`TABLE_BLOCK_BYTES`], each
/// labelled with the cell range it covers (`A5:F40`).
#[derive(Debug)]
pub(crate) struct Packer {
    first_col: u32,
    last_col: u32,
    text: String,
    rows: Option<(u32, u32)>,
}

impl Packer {
    /// Columns are 0-based and only used for the block label.
    pub(crate) fn new(first_col: u32, last_col: u32) -> Self {
        Self {
            first_col,
            last_col,
            text: String::new(),
            rows: None,
        }
    }

    /// Widen the columns named in block labels (a table grew).
    pub(crate) fn set_cols(&mut self, first_col: u32, last_col: u32) {
        self.first_col = first_col;
        self.last_col = last_col;
    }

    /// Add a line for sheet row `row`; returns a full block when the line
    /// doesn't fit in the open one.
    pub(crate) fn push(&mut self, row: u32, line: &str) -> Option<Item> {
        let full = if !self.text.is_empty() && self.text.len() + 1 + line.len() + 2 > TABLE_BLOCK_BYTES {
            self.take()
        } else {
            None
        };
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(line);
        self.rows = Some(match self.rows {
            Some((a, _)) => (a, row),
            None => (row, row),
        });
        full
    }

    /// The open block, if any.
    pub(crate) fn take(&mut self) -> Option<Item> {
        if self.text.is_empty() {
            return None;
        }
        let (a, b) = self.rows.take().unwrap_or((1, 1));
        let label = range_ref(self.first_col, a, self.last_col, b);
        Some(Item::text(BlockKind::Table, std::mem::take(&mut self.text)).with_label(label))
    }
}

/// Bytes an item adds to the document text (the emitter appends a blank line).
pub(crate) fn item_bytes(item: &Item) -> usize {
    match item {
        Item::Heading { text, .. } => text.len() + 2,
        Item::Text { text, .. } => text.len() + 2,
        Item::Table { rows, .. } => rows
            .iter()
            .map(|r| r.iter().map(|c| c.len() + 3).sum::<usize>() + 1)
            .sum(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_letters() {
        assert_eq!(col_letter(0), "A");
        assert_eq!(col_letter(25), "Z");
        assert_eq!(col_letter(26), "AA");
        assert_eq!(col_letter(701), "ZZ");
        assert_eq!(col_letter(702), "AAA");
        assert_eq!(range_ref(0, 3, 5, 240), "A3:F240");
    }

    #[test]
    fn rows_are_self_contained_lines() {
        let lines = row_lines(57, &[("Region", "EMEA"), ("2024 / Q1", "1234.5"), ("", "loose")]);
        assert_eq!(lines, ["Row 57: Region: EMEA | 2024 / Q1: 1234.5 | loose"]);
    }

    #[test]
    fn wide_rows_are_sliced_with_the_row_label() {
        let fields: Vec<(String, String)> = (0..150)
            .map(|i| (format!("Column {i}"), format!("value {i}")))
            .collect();
        let refs: Vec<(&str, &str)> = fields.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let lines = row_lines(9, &refs);
        assert!(lines.len() > 1);
        assert!(lines[0].starts_with("Row 9: Column 0: value 0 | "));
        for l in &lines[1..] {
            assert!(l.starts_with("Row 9 (cont.): Column "), "{l:.40}");
        }
        assert!(lines.iter().all(|l| l.len() <= ROW_SLICE_BYTES));
        let all = lines.join(" ");
        assert!(all.contains("Column 149: value 149"));

        let long = "word ".repeat(1000);
        let lines = row_lines(2, &[("Notes", long.trim())]);
        assert!(lines.len() >= 3);
        assert!(lines.iter().all(|l| l.len() <= ROW_SLICE_BYTES));
        assert!(lines[1].starts_with("Row 2 (cont.): word"));
    }

    #[test]
    fn packer_fills_blocks_with_range_labels() {
        let mut p = Packer::new(0, 2);
        let mut items = Vec::new();
        for r in 2..200 {
            if let Some(item) = p.push(r, &format!("Row {r}: A: {} | B: x", "y".repeat(30))) {
                items.push(item);
            }
        }
        items.extend(p.take());
        assert!(items.len() > 2);
        for item in &items {
            let Item::Text { text, label, kind } = item else {
                panic!()
            };
            assert_eq!(*kind, BlockKind::Table);
            assert!(text.len() + 2 <= TABLE_BLOCK_BYTES);
            assert!(label.as_deref().unwrap().starts_with('A'));
        }
        let Item::Text { label, .. } = &items[0] else { panic!() };
        assert!(label.as_deref().unwrap().starts_with("A2:C"));
    }
}
