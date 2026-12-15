//! Spreadsheet parser (.xlsx, .xlsm, .xlsb, .xls, .ods).
//!
//! Every sheet is a level-1 section (hidden sheets marked "(hidden)"; very
//! hidden, chart, dialog and macro sheets are left out). Its tables are found
//! by [`region::SheetBuilder`] and written one self-contained line per row
//! (`Row 57: Region: EMEA | 2024 / Q1: 1234.5`), see [`rows`]. Values appear
//! as the formula bar shows them ([`value`]). A "Defined names" section lists
//! the workbook's named ranges.
//!
//! xlsx and xlsb sheets are streamed row by row; xls and ods sheets are read
//! whole (their readers have no streaming API). Extracted text is capped per
//! document; rows past the cap are named in an explicit block and a notice.

pub(crate) mod region;
pub(crate) mod rows;
mod source;
pub(crate) mod value;

use std::path::Path;

use calamine::{SheetType, SheetVisible};

use super::BlockSink;
use super::rich::{Emitter, Item};
use crate::error::{Error, Result};
use region::{Budget, Merge, SheetBuilder};

/// Most extracted text per document (bytes); rows beyond are not indexed.
pub(crate) const TEXT_LIMIT: usize = 25 * 1024 * 1024;

pub fn parse(path: &Path, sink: &mut dyn BlockSink) -> Result<()> {
    parse_with_limit(path, sink, TEXT_LIMIT)
}

pub(crate) fn parse_with_limit(path: &Path, sink: &mut dyn BlockSink, limit: usize) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let mut book = match ext.as_str() {
        "xlsx" | "xlsm" => {
            // An encrypted workbook is a compound file, not a zip.
            super::xml::reject_compound_file(path, "Excel", ".xlsx")?;
            source::Book::xlsx(path)?
        }
        "xlsb" => source::Book::open(path, source::Format::Xlsb)?,
        "xls" => source::Book::open(path, source::Format::Xls)?,
        "ods" => source::Book::open(path, source::Format::Ods)?,
        _ => source::Book::open(path, source::Format::Auto)?,
    };
    let title = book.title.clone();
    let mut e = Emitter::start(sink, title.as_deref())?;
    let mut budget = Budget::new(limit);
    let mut skipped: Vec<String> = Vec::new();
    let mut missing_results = 0usize;
    let mut capped = false;

    let sheets: Vec<calamine::Sheet> = book.sheets();
    for sheet in sheets {
        if sheet.typ != SheetType::WorkSheet || sheet.visible == SheetVisible::VeryHidden {
            continue;
        }
        if budget.exhausted() {
            skipped.push(sheet.name.clone());
            continue;
        }
        let info = book.sheet_info(&sheet.name);
        missing_results += info.missing_results;
        let merges: Vec<Merge> = info.merges;
        let mut builder = SheetBuilder::new(&mut budget, merges);
        let last_row = book
            .stream_rows(&sheet.name, &mut |row| {
                builder.push(row);
                builder.stopped().is_none()
            })
            .map_err(|message| Error::Parse {
                path: path.to_path_buf(),
                message: format!("sheet \"{}\": {message}", sheet.name),
            })?;
        let stopped = builder.stopped();
        let items = builder.finish();
        if items.is_empty() && stopped.is_none() {
            continue;
        }
        let title = match sheet.visible {
            SheetVisible::Hidden => format!("{} (hidden)", sheet.name),
            _ => sheet.name.clone(),
        };
        e.push(Item::heading(1, title))?;
        for item in items {
            e.push(item)?;
        }
        if let Some(first) = stopped {
            capped = true;
            let last = info.last_row.max(last_row).max(first);
            let rows = if last > first {
                format!("Rows {first}–{last}")
            } else {
                format!("Row {first}")
            };
            e.push(Item::para(format!(
                "{rows} of sheet {} not indexed (size limit).",
                sheet.name
            )))?;
        }
    }
    if !skipped.is_empty() {
        capped = true;
        let list = skipped.join(", ");
        let noun = if skipped.len() == 1 { "Sheet" } else { "Sheets" };
        e.push(Item::para(format!("{noun} {list} not indexed (size limit).")))?;
    }

    let names: Vec<(String, String)> = book
        .defined_names()
        .into_iter()
        .filter(|(n, _)| !n.starts_with("_xlnm.") && !n.starts_with("_xlfn."))
        .collect();
    if !names.is_empty() {
        e.push(Item::heading(1, "Defined names"))?;
        let lines: Vec<String> = names.iter().map(|(n, r)| format!("{n}: {r}")).collect();
        let mut text = String::new();
        for line in lines {
            if !text.is_empty() && text.len() + line.len() + 1 > super::rich::TABLE_BLOCK_BYTES {
                e.push(Item::para(std::mem::take(&mut text)))?;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&line);
        }
        e.push(Item::para(text))?;
    }

    if capped {
        e.sink().notice(&format!(
            "Only the first {} of this workbook's text is indexed; later rows are not searchable.",
            size(limit)
        ));
    }
    if missing_results > 0 {
        let cells = if missing_results == 1 { "cell has" } else { "cells have" };
        e.sink().notice(&format!(
            "{missing_results} formula {cells} no saved result, so their values are missing; open and save the workbook in Excel to include them."
        ));
    }
    Ok(())
}

/// A byte count for people: "25 MB", "300 KB".
pub(crate) fn size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{} MB", bytes / (1024 * 1024))
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

#[cfg(test)]
mod tests;
