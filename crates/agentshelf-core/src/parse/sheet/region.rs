//! Finds the tables in a sheet while its rows stream past.
//!
//! A *band* is a run of rows without a fully blank row. A band's first rows
//! (up to [`SAMPLE_ROWS`]) are held back to decide its layout: column groups
//! split at two or more empty columns, caption rows at the top, a header
//! block of up to three rows, or a form (`Label: value`). The layout is then
//! applied to every row of the band as it arrives. Each column group of a
//! band is a *region* (a table), unless it continues the matching table of
//! the band above (no header, same columns).
//!
//! Output is kept per sheet (bounded by the document's size budget), because
//! a sheet's outline depends on how many regions it turns out to have.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::rows::{Packer, col_label, item_bytes, range_ref, row_lines};
use super::value::{CellVal, Kind};
use crate::parse::rich::Item;

/// Rows of a band examined before its layout is fixed.
pub(crate) const SAMPLE_ROWS: usize = 50;
/// Most stacked header rows.
const MAX_HEADER_ROWS: usize = 3;
/// Most caption rows at the top of a region.
const MAX_CAPTIONS: usize = 3;
/// Longest caption used in a section title.
const TITLE_CHARS: usize = 80;

/// One sheet row with its non-empty cells, sorted by column.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    /// 1-based sheet row number.
    pub row: u32,
    pub cells: Vec<CellVal>,
}

/// A merged range: rows 1-based, columns 0-based, inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Merge {
    pub r0: u32,
    pub c0: u32,
    pub r1: u32,
    pub c1: u32,
}

/// The document-wide cap on extracted text.
#[derive(Debug)]
pub(crate) struct Budget {
    pub used: usize,
    pub limit: usize,
}

impl Budget {
    pub(crate) fn new(limit: usize) -> Self {
        Self { used: 0, limit }
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.used >= self.limit
    }

    /// Reserve `n` bytes; false (and nothing reserved) if they don't fit.
    pub(crate) fn take(&mut self, n: usize) -> bool {
        if self.used + n > self.limit {
            self.used = self.limit;
            return false;
        }
        self.used += n;
        true
    }
}

#[derive(Debug)]
struct Region {
    captions: Vec<String>,
    first_row: u32,
    last_row: u32,
    first_col: u32,
    last_col: u32,
    /// Header label per column.
    labels: BTreeMap<u32, String>,
    /// One column without a header: values are written without a label.
    bare: bool,
    form: bool,
    /// Header rows, written as plain rows if the table has no data.
    header_rows: Vec<Row>,
    data_rows: usize,
    items: Vec<Item>,
    packer: Packer,
    /// Band this region last received rows from.
    band: usize,
}

impl Region {
    fn new(first_row: u32, first_col: u32, last_col: u32, band: usize) -> Self {
        Self {
            captions: Vec::new(),
            first_row,
            last_row: first_row,
            first_col,
            last_col,
            labels: BTreeMap::new(),
            bare: false,
            form: false,
            header_rows: Vec::new(),
            data_rows: 0,
            items: Vec::new(),
            packer: Packer::new(first_col, last_col),
            band,
        }
    }

    fn label(&self, col: u32) -> String {
        if self.bare {
            return String::new();
        }
        self.labels.get(&col).cloned().unwrap_or_else(|| col_label(col))
    }

    /// The text lines for a data row.
    fn lines(&self, row: &Row) -> Vec<String> {
        if self.form {
            return vec![form_line(&row.cells)];
        }
        let labels: Vec<String> = row.cells.iter().map(|c| self.label(c.col)).collect();
        let fields: Vec<(&str, &str)> = labels
            .iter()
            .zip(&row.cells)
            .map(|(l, c)| (l.as_str(), c.text.as_str()))
            .collect();
        row_lines(row.row, &fields)
    }

    fn title(&self) -> String {
        let range = range_ref(self.first_col, self.first_row, self.last_col, self.last_row);
        match self.captions.first() {
            Some(c) => {
                let mut t: String = c.chars().take(TITLE_CHARS).collect();
                if t.len() < c.len() {
                    t.push('…');
                }
                format!("{t} ({range})")
            }
            None => range,
        }
    }
}

/// `Label: value | value` for a form row (label in its first column).
fn form_line(cells: &[CellVal]) -> String {
    match cells {
        [first, rest @ ..] if first.kind == Kind::Text && !rest.is_empty() => {
            let vals: Vec<&str> = rest.iter().map(|c| c.text.as_str()).collect();
            format!("{}: {}", first.text, vals.join(" | "))
        }
        _ => cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join(" | "),
    }
}

/// How a band's columns map onto regions.
#[derive(Debug)]
struct Layout {
    /// Upper column bound (inclusive) of each group's partition, ascending.
    bounds: Vec<u32>,
    /// Region index per group (None: the group had no rows in the sample).
    regions: Vec<Option<usize>>,
}

impl Layout {
    fn group_of(&self, col: u32) -> usize {
        self.bounds
            .iter()
            .position(|&b| col <= b)
            .unwrap_or(self.bounds.len() - 1)
    }
}

/// Builds one sheet's regions from its rows, in order.
pub(crate) struct SheetBuilder<'a> {
    budget: &'a mut Budget,
    merges: Vec<Merge>,
    /// Next merge (sorted by top row) not yet active.
    next_merge: usize,
    /// Vertical merges covering the current row, with their top-left value.
    active: Vec<(Merge, Option<CellVal>)>,
    regions: Vec<Region>,
    band: Vec<Row>,
    band_no: usize,
    layout: Option<Layout>,
    last_row: Option<u32>,
    /// Captions from a band of title rows, waiting for the table below.
    pending: Vec<(u32, u32, String)>,
    /// First row that was not written because the budget ran out.
    stopped: Option<u32>,
}

impl<'a> SheetBuilder<'a> {
    pub(crate) fn new(budget: &'a mut Budget, mut merges: Vec<Merge>) -> Self {
        merges.sort_by_key(|m| (m.r0, m.c0));
        Self {
            budget,
            merges,
            next_merge: 0,
            active: Vec::new(),
            regions: Vec::new(),
            band: Vec::new(),
            band_no: 0,
            layout: None,
            last_row: None,
            pending: Vec::new(),
            stopped: None,
        }
    }

    /// The first row not written because the size budget ran out.
    pub(crate) fn stopped(&self) -> Option<u32> {
        self.stopped
    }

    /// Add the next row (rows must come in ascending order).
    pub(crate) fn push(&mut self, mut row: Row) {
        if self.stopped.is_some() {
            return;
        }
        row.cells.sort_by_key(|c| c.col);
        self.spread_merges(&mut row);
        if row.cells.is_empty() {
            return;
        }
        if self.last_row.is_some_and(|r| row.row > r + 1) {
            self.end_band();
        }
        self.last_row = Some(row.row);
        if self.layout.is_some() {
            self.write_row(row);
        } else {
            self.band.push(row);
            if self.band.len() >= SAMPLE_ROWS {
                self.decide();
            }
        }
    }

    /// Merged cells show their value in every row they cover (a region name
    /// merged down a block of rows); remember top-left values, fill below.
    fn spread_merges(&mut self, row: &mut Row) {
        // Merges that start at or above this row become active (rows only
        // move down, so each merge is looked at once).
        while let Some(m) = self.merges.get(self.next_merge).filter(|m| m.r0 <= row.row) {
            if m.r1 > m.r0 {
                self.active.push((*m, None));
            }
            self.next_merge += 1;
        }
        self.active.retain(|(m, _)| m.r1 >= row.row);
        let mut added = false;
        for (m, value) in &mut self.active {
            if m.r0 == row.row {
                *value = row.cells.iter().find(|c| c.col == m.c0).cloned();
            } else if let Some(v) = value
                && !row.cells.iter().any(|c| c.col == m.c0)
            {
                row.cells.push(CellVal { col: m.c0, ..v.clone() });
                added = true;
            }
        }
        if added {
            row.cells.sort_by_key(|c| c.col);
        }
    }

    /// Merges that start within rows `first..=last` (header candidates).
    fn merges_in(&self, first: u32, last: u32) -> &[Merge] {
        let a = self.merges.partition_point(|m| m.r0 < first);
        let b = self.merges.partition_point(|m| m.r0 <= last);
        &self.merges[a..b.max(a)]
    }

    fn end_band(&mut self) {
        if self.layout.is_none() && !self.band.is_empty() {
            self.decide();
        }
        // A table's open block stays open: a later band may continue it.
        self.layout = None;
        self.band_no += 1;
    }

    fn flush_region(&mut self, r: usize) {
        let region = &mut self.regions[r];
        if let Some(item) = region.packer.take() {
            region.items.push(item);
        }
    }

    /// Fix the layout of the current band from its sample, then write the
    /// sample's rows.
    fn decide(&mut self) {
        let rows = std::mem::take(&mut self.band);
        if rows.is_empty() {
            return;
        }
        // A short band of single text cells is a title for the table below.
        if rows.len() <= MAX_CAPTIONS
            && rows.iter().all(|r| r.cells.len() == 1 && r.cells[0].kind == Kind::Text)
            && self.layout.is_none()
        {
            for r in &rows {
                self.pending.push((r.row, r.cells[0].col, r.cells[0].text.clone()));
            }
            // An empty layout so later rows of this band (none) are ignored.
            self.layout = Some(Layout {
                bounds: vec![u32::MAX],
                regions: vec![None],
            });
            return;
        }

        let cols: BTreeSet<u32> = rows.iter().flat_map(|r| r.cells.iter().map(|c| c.col)).collect();
        let groups = column_groups(&cols);
        let mut bounds = Vec::new();
        for (i, g) in groups.iter().enumerate() {
            match groups.get(i + 1) {
                Some(next) => bounds.push(g.1 + (next.0 - g.1) / 2),
                None => bounds.push(u32::MAX),
            }
        }
        let mut layout = Layout {
            bounds,
            regions: vec![None; groups.len()],
        };
        let prev_band = self.band_no.checked_sub(1);
        let mut header_rows: HashSet<(u32, usize)> = HashSet::new();
        for (g, &(lo, hi)) in groups.iter().enumerate() {
            let part: Vec<Row> = rows
                .iter()
                .filter_map(|r| {
                    let cells: Vec<CellVal> = r
                        .cells
                        .iter()
                        .filter(|c| layout.group_of(c.col) == g)
                        .cloned()
                        .collect();
                    (!cells.is_empty()).then_some(Row { row: r.row, cells })
                })
                .collect();
            let shape = analyze(&part, self.merges_in(part[0].row, part[part.len() - 1].row));
            // A headerless band with the columns of a table just above
            // continues that table.
            let continues = if shape.header.is_empty() && shape.captions.is_empty() && self.pending.is_empty() {
                prev_band.and_then(|pb| {
                    self.regions
                        .iter()
                        .rposition(|r| r.band == pb && !r.form && r.first_col <= lo && hi <= r.last_col)
                })
            } else {
                None
            };
            let idx = match continues {
                Some(i) => {
                    self.regions[i].band = self.band_no;
                    i
                }
                None => {
                    let first_row = shape.captions.first().map_or(part[0].row, |c| c.0);
                    let mut region = Region::new(first_row, lo, hi, self.band_no);
                    if g == 0 && !self.pending.is_empty() {
                        let pending = std::mem::take(&mut self.pending);
                        region.first_row = pending[0].0;
                        region.first_col = region.first_col.min(pending.iter().map(|p| p.1).min().unwrap_or(lo));
                        region.captions = pending.into_iter().map(|p| p.2).collect();
                    }
                    region.captions.extend(shape.captions.iter().map(|c| c.1.clone()));
                    region.labels = shape.labels;
                    region.form = shape.form;
                    region.bare = shape.header.is_empty() && !shape.form && lo == hi;
                    region.header_rows = part.iter().filter(|r| shape.header.contains(&r.row)).cloned().collect();
                    self.regions.push(region);
                    self.regions.len() - 1
                }
            };
            layout.regions[g] = Some(idx);
            for r in shape.header.iter().chain(shape.captions.iter().map(|c| &c.0)) {
                header_rows.insert((*r, g));
            }
        }
        self.layout = Some(layout);
        for row in rows {
            // Caption and header cells of a group are not data.
            let row = Row {
                row: row.row,
                cells: row
                    .cells
                    .into_iter()
                    .filter(|c| {
                        let layout = self.layout.as_ref().expect("set");
                        !header_rows.contains(&(row.row, layout.group_of(c.col)))
                    })
                    .collect(),
            };
            self.note_extent(&row);
            if !row.cells.is_empty() {
                self.write_row(row);
            }
            if self.stopped.is_some() {
                return;
            }
        }
    }

    /// Extend region ranges to rows that are only headers or captions.
    fn note_extent(&mut self, row: &Row) {
        let Some(layout) = &self.layout else { return };
        for &r in layout.regions.iter().flatten() {
            let region = &mut self.regions[r];
            if region.header_rows.iter().any(|h| h.row == row.row) {
                region.last_row = region.last_row.max(row.row);
            }
        }
    }

    fn write_row(&mut self, row: Row) {
        let Some(layout) = &self.layout else { return };
        let mut by_group: BTreeMap<usize, Vec<CellVal>> = BTreeMap::new();
        for c in row.cells {
            by_group.entry(layout.group_of(c.col)).or_default().push(c);
        }
        let targets: Vec<(Option<usize>, Vec<CellVal>)> = by_group
            .into_iter()
            .map(|(g, cells)| (layout.regions[g], cells))
            .collect();
        for (region, cells) in targets {
            let Some(r) = region else { continue };
            let part = Row { row: row.row, cells };
            let lines = self.regions[r].lines(&part);
            let bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
            if !self.budget.take(bytes) {
                self.stopped = Some(row.row);
                return;
            }
            let region = &mut self.regions[r];
            region.last_row = region.last_row.max(row.row);
            region.first_col = region.first_col.min(part.cells[0].col);
            region.last_col = region.last_col.max(part.cells[part.cells.len() - 1].col);
            region.data_rows += 1;
            region.packer.set_cols(region.first_col, region.last_col);
            for line in lines {
                if let Some(item) = region.packer.push(row.row, &line) {
                    region.items.push(item);
                }
            }
        }
    }

    /// The sheet's items: an optional level-2 section per region (when there
    /// is more than one, or a caption), captions, then row blocks.
    pub(crate) fn finish(mut self) -> Vec<Item> {
        if self.stopped.is_none() {
            self.end_band();
        }
        for r in 0..self.regions.len() {
            self.flush_region(r);
        }
        let mut regions = std::mem::take(&mut self.regions);
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            let mut region = Region::new(pending[0].0, pending[0].1, pending[0].1, self.band_no);
            region.last_row = pending[pending.len() - 1].0;
            region.captions = pending.into_iter().map(|p| p.2).collect();
            regions.push(region);
        }
        let sections = regions.len() > 1
            || regions
                .iter()
                .any(|r| !r.captions.is_empty() && (r.data_rows > 0 || !r.header_rows.is_empty()));
        let mut out = Vec::new();
        for mut region in regions {
            if region.data_rows == 0 && !region.header_rows.is_empty() {
                // A header with no rows below it is still content.
                let mut packer = Packer::new(region.first_col, region.last_col);
                for h in &region.header_rows {
                    let fields: Vec<(&str, &str)> = h.cells.iter().map(|c| ("", c.text.as_str())).collect();
                    for line in row_lines(h.row, &fields) {
                        region.items.extend(packer.push(h.row, &line));
                    }
                }
                region.items.extend(packer.take());
            }
            if sections {
                out.push(Item::heading(2, region.title()));
            }
            for c in &region.captions {
                out.push(Item::para(c.clone()));
            }
            out.append(&mut region.items);
        }
        // Headings and captions count towards the budget too.
        let extra: usize = out
            .iter()
            .filter(|i| matches!(i, Item::Heading { .. }) || matches!(i, Item::Text { label: None, .. }))
            .map(item_bytes)
            .sum();
        self.budget.used += extra;
        out
    }
}

/// Occupied columns split where two or more empty columns lie between them.
fn column_groups(cols: &BTreeSet<u32>) -> Vec<(u32, u32)> {
    let mut groups: Vec<(u32, u32)> = Vec::new();
    for &c in cols {
        match groups.last_mut() {
            Some(g) if c <= g.1 + 2 => g.1 = c,
            _ => groups.push((c, c)),
        }
    }
    groups
}

/// What a region's sample says about its structure.
#[derive(Debug, Default)]
struct Shape {
    /// (row, text) of caption rows.
    captions: Vec<(u32, String)>,
    /// Header row numbers.
    header: Vec<u32>,
    labels: BTreeMap<u32, String>,
    form: bool,
}

/// A year used as a column label (2024), not a quantity.
fn year_like(c: &CellVal) -> bool {
    c.kind == Kind::Number && c.int.is_some_and(|y| (1900..=2100).contains(&y))
}

fn labelish(c: &CellVal) -> bool {
    c.kind == Kind::Text || year_like(c)
}

/// A row with numbers, dates or booleans that aren't labels.
fn is_data(r: &Row) -> bool {
    r.cells
        .iter()
        .any(|c| matches!(c.kind, Kind::Number | Kind::Date | Kind::Bool) && !year_like(c))
}

fn mostly_text(r: &Row) -> bool {
    let text = r.cells.iter().filter(|c| labelish(c)).count();
    text * 2 >= r.cells.len() && text > 0
}

fn analyze(rows: &[Row], merges: &[Merge]) -> Shape {
    let mut shape = Shape::default();
    let cols: BTreeSet<u32> = rows.iter().flat_map(|r| r.cells.iter().map(|c| c.col)).collect();
    let width = cols.len();
    let mut i = 0;
    // Single text cells above a wider table are captions.
    if width >= 2 {
        let k = rows
            .iter()
            .take(MAX_CAPTIONS)
            .take_while(|r| r.cells.len() == 1 && r.cells[0].kind == Kind::Text)
            .count();
        if rows.get(k).is_some_and(|r| r.cells.len() > 1) {
            shape.captions = rows[..k].iter().map(|r| (r.row, r.cells[0].text.clone())).collect();
            i = k;
        }
    }
    let body = &rows[i..];
    if body.is_empty() {
        return shape;
    }
    // Checked before headers: a form's first label/value rows are all text
    // and would otherwise pass for a header block.
    if is_form(body, &cols) {
        shape.form = true;
        return shape;
    }
    let first_data = body.iter().position(is_data);
    let header: &[Row] = match first_data {
        Some(k) if k > 0 && k <= MAX_HEADER_ROWS && body[..k].iter().all(mostly_text) => &body[..k],
        Some(0) => &[],
        _ if text_header(body) => &body[..1],
        _ => &[],
    };
    if header.is_empty() {
        // A form: a label column and a value or two.
        let first_col = cols.iter().next().copied().unwrap_or(0);
        let labelled = body
            .iter()
            .filter(|r| r.cells[0].col == first_col && r.cells[0].kind == Kind::Text)
            .count();
        shape.form =
            (2..=3).contains(&width) && labelled * 3 >= body.len() * 2 && body.iter().any(|r| r.cells.len() >= 2);
        return shape;
    }
    shape.header = header.iter().map(|r| r.row).collect();
    shape.labels = header_labels(header, merges, &cols);
    shape
}

fn cell(r: &Row, col: u32) -> Option<&CellVal> {
    r.cells.iter().find(|c| c.col == col)
}

/// A label/value form: two columns (a sparse third allowed), text labels in
/// the first, mostly unique, and values of mixed kinds (text and numbers,
/// percentages, dates) in the second. A real two-column table has one value
/// type under its header, so it stays a table.
fn is_form(rows: &[Row], cols: &BTreeSet<u32>) -> bool {
    let mut it = cols.iter().copied();
    let (Some(label_col), Some(value_col)) = (it.next(), it.next()) else {
        return false;
    };
    let third = it.next();
    if it.next().is_some() || rows.len() < 2 {
        return false;
    }
    if let Some(t) = third {
        let used = rows.iter().filter(|r| cell(r, t).is_some()).count();
        if used * 3 > rows.len() {
            return false;
        }
    }
    let labels: Vec<&CellVal> = rows.iter().filter_map(|r| cell(r, label_col)).collect();
    let text_labels: Vec<&str> = labels
        .iter()
        .filter(|c| c.kind == Kind::Text)
        .map(|c| c.text.as_str())
        .collect();
    if labels.is_empty() || text_labels.len() * 5 < labels.len() * 4 {
        return false;
    }
    let distinct: BTreeSet<&str> = text_labels.iter().copied().collect();
    if distinct.len() * 10 < text_labels.len() * 9 {
        return false;
    }
    // Value kinds, leaving out a first row that could be a header.
    let first_is_header = rows[0].cells.iter().all(|c| c.kind == Kind::Text);
    let values: Vec<&CellVal> = rows
        .iter()
        .skip(usize::from(first_is_header))
        .filter_map(|r| cell(r, value_col))
        .collect();
    let text = values.iter().filter(|c| c.kind == Kind::Text).count();
    let other = values.len() - text;
    // Mixed: both kinds, the rarer one at least a fifth of the values.
    text > 0 && other > 0 && text.min(other) * 5 >= values.len()
}

/// For a sample without numbers: is the first row a header? Text, covering
/// most columns, distinct, short, and not repeated below.
fn text_header(rows: &[Row]) -> bool {
    let Some(first) = rows.first() else { return false };
    if rows.len() < 2 || first.cells.len() < 2 {
        return false;
    }
    let cols: BTreeSet<u32> = rows.iter().flat_map(|r| r.cells.iter().map(|c| c.col)).collect();
    if first.cells.len() * 5 < cols.len() * 3 || !first.cells.iter().all(|c| c.kind == Kind::Text) {
        return false;
    }
    let distinct: BTreeSet<&str> = first.cells.iter().map(|c| c.text.as_str()).collect();
    if distinct.len() < first.cells.len() || first.cells.iter().any(|c| c.text.chars().count() > 60) {
        return false;
    }
    !rows[1..]
        .iter()
        .flat_map(|r| &r.cells)
        .any(|c| first.cells.iter().any(|h| h.col == c.col && h.text == c.text))
}

/// Header labels per column: stacked rows joined " / ", merged header cells
/// and blank cells right of a label (above the last header row) spread.
fn header_labels(header: &[Row], merges: &[Merge], cols: &BTreeSet<u32>) -> BTreeMap<u32, String> {
    let (Some(&lo), Some(&hi)) = (cols.iter().next(), cols.iter().next_back()) else {
        return BTreeMap::new();
    };
    let mut grid: Vec<BTreeMap<u32, String>> = header
        .iter()
        .map(|r| r.cells.iter().map(|c| (c.col, c.text.clone())).collect())
        .collect();
    // Merged cells: the top-left value covers the whole merged area.
    for m in merges {
        let top = header.iter().position(|r| r.row == m.r0);
        let Some(top) = top else { continue };
        let Some(value) = grid[top].get(&m.c0).cloned() else {
            continue;
        };
        for (j, r) in header.iter().enumerate() {
            if r.row < m.r0 || r.row > m.r1 {
                continue;
            }
            for c in m.c0.max(lo)..=m.c1.min(hi) {
                grid[j].entry(c).or_insert_with(|| value.clone());
            }
        }
    }
    // Group labels above the last row spread right over blank cells.
    let last = grid.len() - 1;
    let below: BTreeSet<u32> = grid[last].keys().copied().collect();
    for row in grid.iter_mut().take(last) {
        let mut carry: Option<String> = None;
        for c in lo..=hi {
            match row.get(&c) {
                Some(v) => carry = Some(v.clone()),
                None if below.contains(&c) => {
                    if let Some(v) = &carry {
                        row.insert(c, v.clone());
                    }
                }
                None => carry = None,
            }
        }
    }
    let mut labels = BTreeMap::new();
    for c in lo..=hi {
        let mut parts: Vec<&str> = Vec::new();
        for row in &grid {
            if let Some(v) = row.get(&c)
                && parts.last() != Some(&v.as_str())
            {
                parts.push(v);
            }
        }
        if !parts.is_empty() {
            labels.insert(c, parts.join(" / "));
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(col: u32, s: &str) -> CellVal {
        CellVal::text(col, s)
    }

    fn n(col: u32, v: f64) -> CellVal {
        CellVal {
            col,
            text: super::super::value::number(v),
            kind: Kind::Number,
            int: (v.fract() == 0.0).then_some(v as i64),
        }
    }

    fn row(r: u32, cells: Vec<CellVal>) -> Row {
        Row { row: r, cells }
    }

    fn texts(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                Item::Heading { level, text } => format!("H{level} {text}"),
                Item::Text { text, .. } => text.clone(),
                Item::Table { .. } => unreachable!(),
            })
            .collect()
    }

    fn build(rows: Vec<Row>, merges: Vec<Merge>) -> Vec<String> {
        let mut budget = Budget::new(usize::MAX / 2);
        let mut b = SheetBuilder::new(&mut budget, merges);
        for r in rows {
            b.push(r);
        }
        texts(&b.finish())
    }

    #[test]
    fn title_merged_two_row_header_and_totals() {
        let rows = vec![
            row(1, vec![t(0, "Regional sales")]),
            row(3, vec![t(0, "Region"), t(1, "2024"), t(5, "Notes")]),
            row(4, vec![t(1, "Q1"), t(2, "Q2"), t(3, "Q3"), t(4, "Q4")]),
            row(5, vec![t(0, "EMEA"), n(1, 1234.5), n(2, 10.0), n(3, 11.0), n(4, 12.0)]),
            row(6, vec![t(0, "APAC"), n(1, 99.0), n(4, 7.0), t(5, "estimate")]),
            row(7, vec![t(0, "Total"), n(1, 1333.5)]),
        ];
        let merges = vec![
            Merge {
                r0: 3,
                c0: 0,
                r1: 4,
                c1: 0,
            },
            Merge {
                r0: 3,
                c0: 1,
                r1: 3,
                c1: 4,
            },
        ];
        let out = build(rows, merges);
        assert_eq!(out[0], "H2 Regional sales (A1:F7)");
        assert_eq!(out[1], "Regional sales");
        assert_eq!(
            out[2],
            "Row 5: Region: EMEA | 2024 / Q1: 1234.5 | 2024 / Q2: 10 | 2024 / Q3: 11 | 2024 / Q4: 12\n\
             Row 6: Region: APAC | 2024 / Q1: 99 | 2024 / Q4: 7 | Notes: estimate\n\
             Row 7: Region: Total | 2024 / Q1: 1333.5"
        );
    }

    #[test]
    fn blank_header_cells_spread_from_the_label_on_their_left() {
        let rows = vec![
            row(1, vec![t(1, "2024"), t(3, "2025")]),
            row(2, vec![t(0, "Region"), t(1, "H1"), t(2, "H2"), t(3, "H1"), t(4, "H2")]),
            row(3, vec![t(0, "EMEA"), n(1, 1.0), n(2, 2.0), n(3, 3.0), n(4, 4.0)]),
        ];
        let out = build(rows, vec![]);
        assert_eq!(
            out,
            ["Row 3: Region: EMEA | 2024 / H1: 1 | 2024 / H2: 2 | 2025 / H1: 3 | 2025 / H2: 4"]
        );
    }

    #[test]
    fn two_tables_side_by_side_and_stacked() {
        let mut rows = vec![
            row(1, vec![t(0, "Name"), t(1, "Qty"), t(5, "Code"), t(6, "Rate")]),
            row(2, vec![t(0, "Bolt"), n(1, 5.0), t(5, "X1"), n(6, 0.5)]),
        ];
        // A later band with the same columns and no header continues table one.
        rows.push(row(4, vec![t(0, "Nut"), n(1, 7.0)]));
        let out = build(rows, vec![]);
        assert_eq!(
            out,
            [
                "H2 A1:B4",
                "Row 2: Name: Bolt | Qty: 5\nRow 4: Name: Nut | Qty: 7",
                "H2 F1:G2",
                "Row 2: Code: X1 | Rate: 0.5",
            ]
        );
    }

    #[test]
    fn forms_are_label_value_lines() {
        let rows = vec![
            row(1, vec![t(0, "Inputs")]),
            row(
                2,
                vec![
                    t(0, "Discount rate"),
                    CellVal {
                        text: "8%".into(),
                        ..n(1, 0.08)
                    },
                ],
            ),
            row(3, vec![t(0, "Model owner"), t(1, "Finance")]),
            row(4, vec![t(0, "Horizon (years)"), n(1, 10.0)]),
        ];
        let out = build(rows, vec![]);
        assert_eq!(
            out,
            [
                "H2 Inputs (A1:B4)",
                "Inputs",
                "Discount rate: 8%\nModel owner: Finance\nHorizon (years): 10"
            ]
        );
    }

    fn d(col: u32, s: &str) -> CellVal {
        CellVal {
            col,
            text: s.into(),
            kind: Kind::Date,
            int: None,
        }
    }

    fn pct(col: u32, v: f64, s: &str) -> CellVal {
        CellVal {
            text: s.into(),
            ..n(col, v)
        }
    }

    #[test]
    fn summary_forms_are_not_mistaken_for_a_header_block() {
        let rows = vec![
            row(1, vec![t(0, "Acme Retail — FY2025 financial model")]),
            row(3, vec![t(0, "Company"), t(1, "Acme Retail Inc.")]),
            row(4, vec![t(0, "Currency"), t(1, "USD thousands")]),
            row(5, vec![t(0, "Prepared by"), t(1, "Finance team")]),
            row(6, vec![t(0, "Discount rate"), pct(1, 0.08, "8%")]),
            row(7, vec![t(0, "Tax rate"), pct(1, 0.21, "21%")]),
            row(8, vec![t(0, "Fiscal year"), n(1, 2025.0)]),
            row(9, vec![t(0, "Last updated"), d(1, "2025-11-30")]),
        ];
        let out = build(rows, vec![]);
        assert_eq!(
            out,
            [
                "H2 Acme Retail — FY2025 financial model (A1:B9)",
                "Acme Retail — FY2025 financial model",
                "Company: Acme Retail Inc.\nCurrency: USD thousands\nPrepared by: Finance team\n\
                 Discount rate: 8%\nTax rate: 21%\nFiscal year: 2025\nLast updated: 2025-11-30"
            ]
        );
    }

    #[test]
    fn two_column_tables_with_a_header_stay_tables() {
        let rows = vec![
            row(1, vec![t(0, "Name"), t(1, "Value")]),
            row(2, vec![t(0, "Alpha"), n(1, 1.5)]),
            row(3, vec![t(0, "Beta"), n(1, 2.5)]),
            row(4, vec![t(0, "Gamma"), n(1, 3.5)]),
        ];
        assert_eq!(
            build(rows, vec![]),
            ["Row 2: Name: Alpha | Value: 1.5\nRow 3: Name: Beta | Value: 2.5\nRow 4: Name: Gamma | Value: 3.5"]
        );
        let rows = vec![
            row(1, vec![t(0, "Term"), t(1, "Definition")]),
            row(
                2,
                vec![
                    t(0, "EBITDA"),
                    t(1, "Earnings before interest, taxes, depreciation and amortisation"),
                ],
            ),
            row(3, vec![t(0, "WACC"), t(1, "Weighted average cost of capital")]),
            row(4, vec![t(0, "Capex"), t(1, "Capital expenditure")]),
        ];
        let out = build(rows, vec![]);
        assert_eq!(out.len(), 1);
        assert!(
            out[0].starts_with(
                "Row 2: Term: EBITDA | Definition: Earnings before interest, taxes, depreciation and amortisation\n\
                 Row 3: Term: WACC | Definition: Weighted"
            ),
            "{}",
            out[0]
        );
    }

    #[test]
    fn headerless_tables_use_column_letters_and_single_tables_have_no_sections() {
        let rows = vec![
            row(2, vec![t(1, "a"), n(2, 1.0), n(4, 1.0)]),
            row(3, vec![t(1, "b"), n(2, 2.0), n(4, 1.0)]),
            row(4, vec![t(1, "c"), n(2, 3.0), t(3, "x"), n(4, 1.0)]),
            row(5, vec![t(1, "d"), n(2, 4.0), n(4, 1.0)]),
        ];
        let out = build(rows, vec![]);
        assert_eq!(out.len(), 1);
        assert!(
            out[0].starts_with("Row 2: Col B: a | Col C: 1 | Col E: 1\n"),
            "{}",
            out[0]
        );
    }

    #[test]
    fn text_only_tables_detect_a_header() {
        let rows = vec![
            row(1, vec![t(0, "Name"), t(1, "Email")]),
            row(2, vec![t(0, "Ada"), t(1, "ada@example.com")]),
            row(3, vec![t(0, "Bob"), t(1, "bob@example.com")]),
        ];
        let out = build(rows, vec![]);
        assert_eq!(
            out,
            ["Row 2: Name: Ada | Email: ada@example.com\nRow 3: Name: Bob | Email: bob@example.com"]
        );
    }

    #[test]
    fn vertical_merges_fill_down() {
        let rows = vec![
            row(1, vec![t(0, "Region"), t(1, "Month"), t(2, "Sales")]),
            row(2, vec![t(0, "EMEA"), t(1, "Jan"), n(2, 1.0)]),
            row(3, vec![t(1, "Feb"), n(2, 2.0)]),
        ];
        let out = build(
            rows,
            vec![Merge {
                r0: 2,
                c0: 0,
                r1: 3,
                c1: 0,
            }],
        );
        assert_eq!(
            out,
            ["Row 2: Region: EMEA | Month: Jan | Sales: 1\nRow 3: Region: EMEA | Month: Feb | Sales: 2"]
        );
    }

    #[test]
    fn budget_stops_at_a_row() {
        let mut budget = Budget::new(300);
        let mut b = SheetBuilder::new(&mut budget, vec![]);
        b.push(row(1, vec![t(0, "K"), t(1, "V")]));
        for r in 2..100 {
            b.push(row(r, vec![t(0, "key"), n(1, r as f64)]));
        }
        let stopped = b.stopped().unwrap();
        assert!(stopped > 2 && stopped < 99, "{stopped}");
        let out = b.finish();
        let last = texts(&out).join("\n");
        assert!(last.contains(&format!("Row {}:", stopped - 1)));
        assert!(!last.contains(&format!("Row {stopped}:")));
    }
}
