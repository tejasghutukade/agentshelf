//! Workbook readers (calamine) behind one interface: sheets, rows in order,
//! merged ranges, defined names.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use calamine::{Data, Dimensions, Ods, Range, Reader, Sheet, Xls, Xlsb, Xlsx, open_workbook};
use quick_xml::events::Event;

use super::region::{Merge, Row};
use super::value::{self, CellVal};
use crate::error::{Error, Result};
use crate::parse::xml::Package;

type Buf = BufReader<File>;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Format {
    Xlsb,
    Xls,
    Ods,
    /// Unknown extension: try each reader.
    Auto,
}

enum Inner {
    Xlsx(Box<Xlsx<Buf>>),
    Xlsb(Box<Xlsb<Buf>>),
    Xls(Box<Xls<Buf>>),
    Ods(Box<Ods<Buf>>),
}

/// Facts about a sheet gathered before its rows are read.
#[derive(Debug, Default)]
pub(crate) struct SheetInfo {
    pub merges: Vec<Merge>,
    /// Formula cells saved without a result.
    pub missing_results: usize,
    /// Last row (1-based) the file declares, 0 if unknown.
    pub last_row: u32,
}

pub(crate) struct Book {
    pub title: Option<String>,
    inner: Inner,
    /// xlsx: the zip (opened a second time) and sheet name → part path, for
    /// the pre-scan of merged cells and formulas.
    zip: Option<zip::ZipArchive<File>>,
    parts: HashMap<String, String>,
}

fn parse_err(path: &Path, e: impl std::fmt::Display) -> Error {
    Error::Parse {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

impl Book {
    pub(crate) fn xlsx(path: &Path) -> Result<Self> {
        let wb: Xlsx<Buf> = open_workbook(path).map_err(|e| parse_err(path, e))?;
        let mut parts = HashMap::new();
        let mut title = None;
        if let Ok(mut pkg) = Package::open(path) {
            title = pkg.title();
            if let Some(main) = pkg.main_part()
                && let Some(root) = pkg.xml(&main)
            {
                let rels = pkg.relationships_of(&main);
                let mut sheets = Vec::new();
                if let Some(list) = root.child("sheets") {
                    sheets.extend(list.elements().filter(|n| n.name == "sheet"));
                }
                for s in sheets {
                    let (Some(name), Some(id)) = (s.attr("name"), s.attr("id")) else {
                        continue;
                    };
                    if let Some((_, _, target)) = rels.iter().find(|(rid, _, _)| rid == id) {
                        parts.insert(name.to_string(), target.clone());
                    }
                }
            }
        }
        let zip = File::open(path).ok().and_then(|f| zip::ZipArchive::new(f).ok());
        Ok(Self {
            title,
            inner: Inner::Xlsx(Box::new(wb)),
            zip,
            parts,
        })
    }

    pub(crate) fn open(path: &Path, format: Format) -> Result<Self> {
        let inner = match format {
            Format::Xlsb => Inner::Xlsb(Box::new(open_workbook(path).map_err(|e| parse_err(path, e))?)),
            Format::Xls => Inner::Xls(Box::new(open_workbook(path).map_err(|e| parse_err(path, e))?)),
            Format::Ods => Inner::Ods(Box::new(open_workbook(path).map_err(|e| parse_err(path, e))?)),
            Format::Auto => match calamine::open_workbook_auto(path).map_err(|e| parse_err(path, e))? {
                calamine::Sheets::Xlsx(wb) => {
                    drop(wb);
                    return Self::xlsx(path);
                }
                calamine::Sheets::Xlsb(wb) => Inner::Xlsb(Box::new(wb)),
                calamine::Sheets::Xls(wb) => Inner::Xls(Box::new(wb)),
                calamine::Sheets::Ods(wb) => Inner::Ods(Box::new(wb)),
            },
        };
        Ok(Self {
            title: None,
            inner,
            zip: None,
            parts: HashMap::new(),
        })
    }

    pub(crate) fn sheets(&self) -> Vec<Sheet> {
        match &self.inner {
            Inner::Xlsx(wb) => wb.sheets_metadata().to_vec(),
            Inner::Xlsb(wb) => wb.sheets_metadata().to_vec(),
            Inner::Xls(wb) => wb.sheets_metadata().to_vec(),
            Inner::Ods(wb) => wb.sheets_metadata().to_vec(),
        }
    }

    pub(crate) fn defined_names(&self) -> Vec<(String, String)> {
        match &self.inner {
            Inner::Xlsx(wb) => wb.defined_names().to_vec(),
            Inner::Xlsb(wb) => wb.defined_names().to_vec(),
            Inner::Xls(wb) => wb.defined_names().to_vec(),
            Inner::Ods(wb) => wb.defined_names().to_vec(),
        }
    }

    pub(crate) fn sheet_info(&mut self, name: &str) -> SheetInfo {
        let dims = |d: Vec<Dimensions>| d.into_iter().map(merge).collect();
        match &mut self.inner {
            Inner::Xlsx(_) => match (self.zip.as_mut(), self.parts.get(name)) {
                (Some(zip), Some(part)) => scan_xlsx_sheet(zip, part),
                _ => SheetInfo::default(),
            },
            Inner::Xlsb(wb) => SheetInfo {
                merges: wb.merge_cells_by_sheet_name(name).map(dims).unwrap_or_default(),
                ..Default::default()
            },
            Inner::Xls(wb) => SheetInfo {
                merges: wb.merge_cells_by_sheet_name(name).map(dims).unwrap_or_default(),
                ..Default::default()
            },
            Inner::Ods(_) => SheetInfo::default(),
        }
    }

    /// Feed the sheet's non-empty rows, in order, to `f` until it returns
    /// false. Returns the last row (1-based) the sheet has, if known.
    pub(crate) fn stream_rows(
        &mut self,
        name: &str,
        f: &mut dyn FnMut(Row) -> bool,
    ) -> std::result::Result<u32, String> {
        let mut rows = RowCollector::new(f);
        match &mut self.inner {
            Inner::Xlsx(wb) => {
                let mut reader = wb.worksheet_cells_reader(name).map_err(|e| e.to_string())?;
                let last = reader.dimensions().end.0 + 1;
                let formats: Vec<Option<String>> = reader
                    .styles()
                    .iter()
                    .map(|s| s.number_format.as_ref().map(|n| n.format_code.clone()))
                    .collect();
                while let Some((cell, style)) = reader.next_cell_with_style_id().map_err(|e| e.to_string())? {
                    let (r, c) = cell.get_position();
                    let format = formats.get(style).and_then(|f| f.as_deref());
                    if !rows.cell(r, value::from_ref(c, cell.get_value(), format)) {
                        return Ok(last);
                    }
                }
                rows.finish();
                Ok(last)
            }
            Inner::Xlsb(wb) => {
                let mut reader = wb.worksheet_cells_reader(name).map_err(|e| e.to_string())?;
                let last = reader.dimensions().end.0 + 1;
                while let Some(cell) = reader.next_cell().map_err(|e| e.to_string())? {
                    let (r, c) = cell.get_position();
                    if !rows.cell(r, value::from_ref(c, cell.get_value(), None)) {
                        return Ok(last);
                    }
                }
                rows.finish();
                Ok(last)
            }
            Inner::Xls(wb) => {
                let range = wb.worksheet_range(name).map_err(|e| e.to_string())?;
                Ok(feed_range(&range, &mut rows))
            }
            Inner::Ods(wb) => {
                let range = wb.worksheet_range(name).map_err(|e| e.to_string())?;
                Ok(feed_range(&range, &mut rows))
            }
        }
    }
}

fn merge(d: Dimensions) -> Merge {
    Merge {
        r0: d.start.0 + 1,
        c0: d.start.1,
        r1: d.end.0 + 1,
        c1: d.end.1,
    }
}

fn feed_range(range: &Range<Data>, rows: &mut RowCollector<'_>) -> u32 {
    let Some((r0, c0)) = range.start() else { return 0 };
    let last = range.end().map_or(0, |e| e.0 + 1);
    for (r, c, d) in range.used_cells() {
        let (r, c) = (r0 + r as u32, c0 + c as u32);
        if !rows.cell(r, value::from_data(c, d)) {
            return last;
        }
    }
    rows.finish();
    last
}

/// Groups streamed cells into rows.
struct RowCollector<'f> {
    f: &'f mut dyn FnMut(Row) -> bool,
    row: Option<u32>,
    cells: Vec<CellVal>,
}

impl<'f> RowCollector<'f> {
    fn new(f: &'f mut dyn FnMut(Row) -> bool) -> Self {
        Self {
            f,
            row: None,
            cells: Vec::new(),
        }
    }

    /// A cell at 0-based row `r`; false when the consumer wants no more.
    fn cell(&mut self, r: u32, v: Option<CellVal>) -> bool {
        if self.row != Some(r) {
            if !self.flush() {
                return false;
            }
            self.row = Some(r);
        }
        if let Some(v) = v {
            self.cells.push(v);
        }
        true
    }

    fn flush(&mut self) -> bool {
        match self.row {
            Some(r) if !self.cells.is_empty() => (self.f)(Row {
                row: r + 1,
                cells: std::mem::take(&mut self.cells),
            }),
            _ => true,
        }
    }

    fn finish(&mut self) {
        self.flush();
        self.row = None;
    }
}

/// One pass over an xlsx sheet part: merged ranges, and formula cells that
/// were saved without a cached result.
fn scan_xlsx_sheet(zip: &mut zip::ZipArchive<File>, part: &str) -> SheetInfo {
    let mut info = SheetInfo::default();
    let Ok(entry) = zip.by_name(part.trim_start_matches('/')) else {
        return info;
    };
    let mut reader = quick_xml::Reader::from_reader(BufReader::new(entry.take(1 << 31)));
    let mut buf = Vec::new();
    let (mut in_cell, mut formula, mut value) = (false, false, false);
    loop {
        buf.clear();
        let ev = match reader.read_event_into(&mut buf) {
            Ok(ev) => ev,
            Err(_) => break,
        };
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(ev, Event::Empty(_));
                match e.local_name().as_ref() {
                    "c" => {
                        // `<c r="B2"/>` is an empty (styled) cell.
                        in_cell = !empty;
                        formula = false;
                        value = false;
                    }
                    "f" if in_cell => formula = true,
                    "v" | "is" if in_cell => value = true,
                    "dimension" => {
                        if let Some(r) = attr(e, "ref") {
                            let end = r.rsplit(':').next().unwrap_or(&r);
                            info.last_row = parse_cell(end).map_or(0, |(row, _)| row);
                        }
                    }
                    "mergeCell" => {
                        if let Some(r) = attr(e, "ref")
                            && let Some((a, b)) = r.split_once(':')
                            && let (Some((r0, c0)), Some((r1, c1))) = (parse_cell(a), parse_cell(b))
                        {
                            info.merges.push(Merge { r0, c0, r1, c1 });
                        }
                    }
                    _ => {}
                }
            }
            Event::End(e) if e.local_name().as_ref() == "c" => {
                if formula && !value {
                    info.missing_results += 1;
                }
                in_cell = false;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    info
}

fn attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(|a| a.value.to_string())
}

/// `C4` / `$C$4` → (row 1-based, column 0-based).
pub(crate) fn parse_cell(s: &str) -> Option<(u32, u32)> {
    let s = s.replace('$', "");
    let split = s.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = s.split_at(split);
    if letters.is_empty() || !letters.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let mut col: u32 = 0;
    for b in letters.bytes() {
        col = col * 26 + u32::from(b.to_ascii_uppercase() - b'A' + 1);
    }
    Some((digits.parse().ok()?, col - 1))
}
