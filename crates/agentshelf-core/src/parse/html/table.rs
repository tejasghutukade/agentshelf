//! Data tables (kept as rows of cells) versus layout tables (walked as
//! containers), by Readability's rules; header rows and cell spans.

use scraper::ElementRef;

use super::walk::Walker;
use crate::parse::rich::squash;

const MAX_COLSPAN: usize = 1000;
const MAX_ROWSPAN: usize = 65534;
/// Widest grid built; cells beyond it are dropped.
const MAX_COLUMNS: usize = 5000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Head,
    Body,
    Foot,
}

/// A table's own rows (not those of nested tables), with their row group.
fn rows(table: ElementRef) -> Vec<(Group, ElementRef)> {
    let mut out = Vec::new();
    for c in table.child_elements() {
        match c.value().name() {
            "tr" => out.push((Group::Body, c)),
            g @ ("thead" | "tbody" | "tfoot") => {
                let group = match g {
                    "thead" => Group::Head,
                    "tfoot" => Group::Foot,
                    _ => Group::Body,
                };
                out.extend(
                    c.child_elements()
                        .filter(|r| r.value().name() == "tr")
                        .map(|r| (group, r)),
                );
            }
            _ => {}
        }
    }
    out
}

fn cells<'a>(row: ElementRef<'a>) -> impl Iterator<Item = ElementRef<'a>> {
    row.child_elements().filter(|c| matches!(c.value().name(), "td" | "th"))
}

fn span(cell: ElementRef, attr: &str, max: usize) -> usize {
    cell.attr(attr)
        .and_then(|s| s.trim().parse::<usize>().ok())
        .map_or(1, |n| n.min(max))
}

/// Whether `table` holds data (Readability's `_markDataTables`).
pub(super) fn is_data(table: ElementRef) -> bool {
    if matches!(table.attr("role"), Some("presentation" | "none")) || table.attr("datatable") == Some("0") {
        return false;
    }
    if table.attr("summary").is_some_and(|s| !s.trim().is_empty()) {
        return true;
    }
    let own_children = || table.child_elements().map(|c| c.value().name().to_string());
    if table
        .child_elements()
        .any(|c| c.value().name() == "caption" && c.children().next().is_some())
    {
        return true;
    }
    if own_children().any(|n| matches!(n.as_str(), "thead" | "tfoot" | "col" | "colgroup")) {
        return true;
    }
    let rows = rows(table);
    if rows.iter().any(|(_, r)| cells(*r).any(|c| c.value().name() == "th")) {
        return true;
    }
    if table.descendent_elements().skip(1).any(|e| e.value().name() == "table") {
        return false;
    }
    let n_rows = rows.len();
    let n_cols = rows
        .iter()
        .map(|(_, r)| cells(*r).map(|c| span(c, "colspan", MAX_COLSPAN)).sum::<usize>())
        .max()
        .unwrap_or(0);
    if n_rows <= 1 || n_cols <= 1 {
        return false;
    }
    n_rows >= 10 || n_cols > 4 || n_rows * n_cols > 10
}

pub(super) struct TableData {
    pub caption: Option<String>,
    pub header: Option<Vec<String>>,
    pub rows: Vec<Vec<String>>,
}

/// A row as one line, cells joined by ` | ` (trailing empty cells dropped).
pub(super) fn row_text(cells: &[String]) -> String {
    let cells: Vec<String> = cells.iter().map(|c| squash(c)).collect();
    let used = cells.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
    cells[..used].join(" | ")
}

/// Read a data table: header rows (thead, or leading rows of `th` only)
/// joined per column; colspan repeats a header across its columns and leaves
/// body columns after the first empty; rowspan repeats the value down.
pub(super) fn read(table: ElementRef, walker: &Walker) -> TableData {
    let caption = table
        .child_elements()
        .find(|c| c.value().name() == "caption")
        .map(|c| walker.lines(c).join(" "))
        .filter(|c| !c.trim().is_empty());
    let mut rows = rows(table);
    // thead first, tfoot last, as rendered.
    rows.sort_by_key(|(g, _)| match g {
        Group::Head => 0,
        Group::Body => 1,
        Group::Foot => 2,
    });
    let has_thead = rows.iter().any(|(g, _)| *g == Group::Head);
    let header_rows = if has_thead {
        rows.iter().filter(|(g, _)| *g == Group::Head).count()
    } else {
        rows.iter()
            .take_while(|(_, r)| {
                let mut cs = cells(*r).peekable();
                cs.peek().is_some() && cs.all(|c| c.value().name() == "th")
            })
            .count()
    };

    // Rows remaining in each row's group, to clip rowspans at the group end.
    let mut left_in_group = vec![0usize; rows.len()];
    for i in (0..rows.len()).rev() {
        left_in_group[i] = if i + 1 < rows.len() && rows[i + 1].0 == rows[i].0 {
            left_in_group[i + 1] + 1
        } else {
            1
        };
    }

    let mut grid: Vec<Vec<String>> = Vec::with_capacity(rows.len());
    // Per column: (rows still covered, text) from a rowspan above.
    let mut carry: Vec<Option<(usize, String)>> = Vec::new();
    for (i, (group, row)) in rows.iter().enumerate() {
        if i > 0 && rows[i - 1].0 != *group {
            carry.clear();
        }
        let is_header = i < header_rows;
        let mut line: Vec<String> = Vec::new();
        let mut col = 0;
        for cell in cells(*row) {
            take_carry(&mut line, &mut col, &mut carry);
            if col >= MAX_COLUMNS {
                break;
            }
            let text = walker.lines(cell).join(" ");
            let colspan = span(cell, "colspan", MAX_COLSPAN).max(1);
            let rowspan = match span(cell, "rowspan", MAX_ROWSPAN) {
                0 => left_in_group[i],
                n => n.min(left_in_group[i]),
            };
            for k in 0..colspan.min(MAX_COLUMNS - col) {
                let value = if k == 0 || is_header {
                    text.clone()
                } else {
                    String::new()
                };
                if rowspan > 1 {
                    if carry.len() <= col + k {
                        carry.resize(col + k + 1, None);
                    }
                    carry[col + k] = Some((rowspan - 1, value.clone()));
                }
                place(&mut line, col + k, value);
            }
            col += colspan;
        }
        // Rowspans reaching past this row's last cell.
        while col < carry.len() {
            if carry[col].is_some() {
                take_carry(&mut line, &mut col, &mut carry);
            } else {
                col += 1;
            }
        }
        grid.push(line);
    }

    let body = grid.split_off(header_rows.min(grid.len()));
    let header = (!grid.is_empty()).then(|| {
        let width = grid.iter().map(Vec::len).max().unwrap_or(0);
        (0..width)
            .map(|c| {
                let mut parts: Vec<String> = Vec::new();
                for row in &grid {
                    let v = row.get(c).map(|s| squash(s)).unwrap_or_default();
                    if !v.is_empty() && parts.last() != Some(&v) {
                        parts.push(v);
                    }
                }
                parts.join(" ")
            })
            .collect::<Vec<_>>()
    });
    let header = header.filter(|h| h.iter().any(|c| !c.is_empty()));
    TableData {
        caption,
        header,
        rows: body,
    }
}

fn place(line: &mut Vec<String>, col: usize, text: String) {
    if line.len() <= col {
        line.resize(col + 1, String::new());
    }
    line[col] = text;
}

/// Fill `line` from rowspans above, starting at `col`, while they cover it.
fn take_carry(line: &mut Vec<String>, col: &mut usize, carry: &mut [Option<(usize, String)>]) {
    while let Some(Some((left, text))) = carry.get_mut(*col) {
        place(line, *col, text.clone());
        *left -= 1;
        if *left == 0 {
            carry[*col] = None;
        }
        *col += 1;
    }
}
