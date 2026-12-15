//! Graphic frames: tables, charts (their cached data) and SmartArt text.

use std::collections::HashMap;

use super::text_body;
use crate::parse::rich::{Item, squash};
use crate::parse::xml::{self, Node};

/// Most chart points (rows) written per chart.
pub(super) const MAX_CHART_POINTS: usize = 200;

/// An `a:tbl` as rows of cells: a header only when the table marks its first
/// row; merged cells continue the value above (vertical) or stay empty
/// (horizontal), so columns stay aligned.
pub(super) fn table(tbl: &Node) -> Option<Item> {
    let first_row = tbl.child("tblPr").and_then(|p| p.attr("firstRow")).is_some_and(is_on);
    let mut rows: Vec<Vec<String>> = Vec::new();
    for tr in tbl.elements().filter(|n| n.name == "tr") {
        let mut row: Vec<String> = Vec::new();
        // Columns still covered by the last cell's gridSpan.
        let mut spanned = 0usize;
        for tc in tr.elements().filter(|n| n.name == "tc") {
            if tc.attr("hMerge").is_some_and(is_on) {
                row.push(String::new());
                spanned = spanned.saturating_sub(1);
                continue;
            }
            // A span without its hMerge placeholder cells: pad.
            row.extend(std::iter::repeat_n(String::new(), spanned));
            let col = row.len();
            let text = if tc.attr("vMerge").is_some_and(is_on) {
                rows.last().and_then(|r| r.get(col)).cloned().unwrap_or_default()
            } else {
                squash(&tc.child("txBody").map(text_body).unwrap_or_default())
            };
            row.push(text);
            spanned = tc
                .attr("gridSpan")
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 1000)
                - 1;
        }
        rows.push(row);
    }
    if rows.iter().all(|r| r.iter().all(String::is_empty)) {
        return None;
    }
    let header = (first_row && !rows.is_empty()).then(|| rows.remove(0));
    Some(Item::Table { header, rows })
}

fn is_on(v: &str) -> bool {
    matches!(v.trim(), "1" | "true" | "on")
}

/// One chart series' cached data.
struct Series {
    name: String,
    /// (point index, label).
    categories: Vec<(u32, String)>,
    /// (point index, value as shown).
    values: Vec<(u32, String)>,
}

/// A chart part (`c:chartSpace`) as a title line and a table: Category, then
/// one column per series, from the values cached in the part.
pub(super) fn chart(root: &Node) -> Vec<Item> {
    let Some(chart) = root.child("chart") else {
        return Vec::new();
    };
    let mut items = Vec::new();
    if let Some(title) = chart.child("title").map(title_text).filter(|t| !t.is_empty()) {
        items.push(Item::para(format!("Chart: {title}")));
    }
    let mut series = Vec::new();
    let mut scatter = false;
    for kind in chart
        .child("plotArea")
        .into_iter()
        .flat_map(|p| p.elements())
        .filter(|n| n.name.ends_with("Chart"))
    {
        let xy = matches!(kind.name.as_str(), "scatterChart" | "bubbleChart");
        scatter |= xy;
        for ser in kind.elements().filter(|n| n.name == "ser") {
            let name = ser
                .child("tx")
                .map(|t| squash(&xml::text_of(t.find("v").unwrap_or(t))))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("Series {}", series.len() + 1));
            let (cat, val) = if xy { ("xVal", "yVal") } else { ("cat", "val") };
            series.push(Series {
                name,
                categories: ser.child(cat).map(points).unwrap_or_default(),
                values: ser.child(val).map(points).unwrap_or_default(),
            });
        }
    }
    if series.is_empty() {
        return items;
    }

    // Rows by point index; scatter series (each with its own x values) by
    // x label.
    let mut grid = Grid {
        scatter,
        ..Grid::default()
    };
    for (s, ser) in series.iter().enumerate() {
        let labels: HashMap<u32, &str> = ser.categories.iter().map(|(i, l)| (*i, l.as_str())).collect();
        for (idx, label) in &ser.categories {
            grid.row(*idx, label);
        }
        for (idx, value) in &ser.values {
            let label = labels.get(idx).map_or_else(|| (idx + 1).to_string(), |l| l.to_string());
            let row = grid.row(*idx, &label);
            grid.cells[row].insert(s, value.clone());
        }
    }
    let mut order: Vec<usize> = (0..grid.keys.len()).collect();
    if !scatter {
        order.sort_by_key(|&r| grid.keys[r].0);
    }
    let total = order.len();
    let rows: Vec<Vec<String>> = order
        .into_iter()
        .take(MAX_CHART_POINTS)
        .map(|r| {
            let mut row = vec![grid.keys[r].1.clone()];
            row.extend((0..series.len()).map(|s| grid.cells[r].get(&s).cloned().unwrap_or_default()));
            row
        })
        .collect();
    let mut header = vec![if scatter { "X" } else { "Category" }.to_string()];
    header.extend(series.iter().map(|s| s.name.clone()));
    items.push(Item::Table {
        header: Some(header),
        rows,
    });
    if total > MAX_CHART_POINTS {
        items.push(Item::para(format!(
            "({} more points not shown)",
            total - MAX_CHART_POINTS
        )));
    }
    items
}

/// Chart rows being collected.
#[derive(Default)]
struct Grid {
    scatter: bool,
    /// (point index, label) per row.
    keys: Vec<(u32, String)>,
    rows: HashMap<String, usize>,
    /// Series number → value, per row.
    cells: Vec<HashMap<usize, String>>,
}

impl Grid {
    /// The row for a point, added if new.
    fn row(&mut self, idx: u32, label: &str) -> usize {
        let key = if self.scatter {
            label.to_string()
        } else {
            idx.to_string()
        };
        if let Some(&r) = self.rows.get(&key) {
            return r;
        }
        self.keys.push((idx, label.to_string()));
        self.cells.push(HashMap::new());
        self.rows.insert(key, self.keys.len() - 1);
        self.keys.len() - 1
    }
}

/// A chart title: rich text paragraphs, or a cell reference's cached text.
fn title_text(title: &Node) -> String {
    let Some(tx) = title.child("tx") else {
        return String::new();
    };
    if let Some(rich) = tx.child("rich") {
        return squash(&text_body(rich));
    }
    squash(&tx.find("v").map(xml::text_of).unwrap_or_default())
}

/// The cached points of a data reference (`c:cat`, `c:val`, `c:xVal`, …),
/// values formatted as the chart shows them (percent formats × 100).
fn points(data: &Node) -> Vec<(u32, String)> {
    let cache = ["numCache", "strCache", "numLit", "strLit"]
        .iter()
        .find_map(|name| data.find(name))
        // Multi-level categories: the innermost level comes first.
        .or_else(|| data.find("multiLvlStrCache").and_then(|m| m.child("lvl")));
    let Some(cache) = cache else { return Vec::new() };
    let format = cache.child("formatCode").map(xml::text_of);
    cache
        .elements()
        .filter(|n| n.name == "pt")
        .filter_map(|pt| {
            let idx = pt.attr("idx")?.trim().parse().ok()?;
            let raw = xml::text_of(pt.child("v")?);
            let fmt = pt.attr("formatCode").map(str::to_string).or_else(|| format.clone());
            Some((idx, value(&raw, fmt.as_deref())))
        })
        .collect()
}

/// A cached value as the chart shows it: percent formats × 100, numbers
/// without float noise; text as-is.
fn value(raw: &str, format: Option<&str>) -> String {
    let raw = raw.trim();
    let Ok(x) = raw.parse::<f64>() else { return squash(raw) };
    if !x.is_finite() {
        return raw.to_string();
    }
    if format.is_some_and(|f| f.contains('%')) {
        return format!("{}%", number(x * 100.0));
    }
    number(x)
}

fn number(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        return format!("{}", x as i64);
    }
    if x.abs() < 1e5 {
        // Round away float noise (0.1 + 0.2), keeping 10 decimals.
        let r = (x * 1e10).round() / 1e10;
        return format!("{r}");
    }
    format!("{x}")
}

/// A SmartArt data part: the text of each content node, one per line.
pub(super) fn smartart(root: &Node) -> Option<String> {
    let list = root.child("ptLst")?;
    let lines: Vec<String> = list
        .elements()
        .filter(|n| n.name == "pt" && n.attr("type").is_none_or(|t| t == "node"))
        .filter_map(|pt| pt.child("t"))
        .map(|t| squash(&text_body(t)))
        .filter(|l| !l.is_empty())
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}
