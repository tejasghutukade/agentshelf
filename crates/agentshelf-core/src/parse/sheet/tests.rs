//! Workbook-level tests: fixtures written with rust_xlsxwriter, and by hand
//! (zip + XML) for what it can't write (1904 dates, missing formula results).

use std::io::Write;
use std::path::{Path, PathBuf};

use rust_xlsxwriter::{DocProperties, ExcelDateTime, Format, FormatAlign, Formula, Workbook};

use super::parse_with_limit;
use crate::error::Result;
use crate::parse::rich::TABLE_BLOCK_BYTES;
use crate::parse::{Block, BlockSink};

#[derive(Default)]
struct Sink {
    title: Option<String>,
    blocks: Vec<Block>,
    notices: Vec<String>,
}

impl BlockSink for Sink {
    fn start(&mut self, title: Option<&str>) -> Result<()> {
        self.title = title.map(str::to_string);
        Ok(())
    }
    fn block(&mut self, block: Block) -> Result<()> {
        self.blocks.push(block);
        Ok(())
    }
    fn notice(&mut self, message: &str) {
        self.notices.push(message.to_string());
    }
}

impl Sink {
    fn text(&self) -> String {
        self.blocks.iter().map(|b| b.text.as_str()).collect()
    }
    fn sections(&self) -> Vec<(u8, String)> {
        self.blocks
            .iter()
            .flat_map(|b| b.sections.iter().map(|s| (s.level, s.title.clone())))
            .collect()
    }
}

fn run(path: &Path) -> Sink {
    run_limit(path, super::TEXT_LIMIT)
}

fn run_limit(path: &Path, limit: usize) -> Sink {
    let mut s = Sink::default();
    parse_with_limit(path, &mut s, limit).unwrap();
    s
}

/// The workbook the integration test also uses, in short.
fn workbook(path: &Path) {
    let mut wb = Workbook::new();
    wb.set_properties(&DocProperties::new().set_title("Quarterly model"));
    let center = Format::new().set_align(FormatAlign::Center);

    let ws = wb.add_worksheet().set_name("Sales").unwrap();
    ws.write_string(0, 0, "Regional sales").unwrap();
    ws.merge_range(2, 0, 3, 0, "Region", &center).unwrap();
    ws.merge_range(2, 1, 2, 4, "2024", &center).unwrap();
    ws.write_string(2, 5, "Notes").unwrap();
    for (i, q) in ["Q1", "Q2", "Q3", "Q4"].iter().enumerate() {
        ws.write_string(3, 1 + i as u16, *q).unwrap();
    }
    ws.write_string(4, 0, "EMEA").unwrap();
    ws.write_row(4, 1, [1234.5, 1100.0, 980.25, 1500.0]).unwrap();
    ws.write_string(5, 0, "APAC").unwrap();
    ws.write_row(5, 1, [800.0, 950.0, 1020.0, 1130.0]).unwrap();
    ws.write_string(5, 5, "new office in Q3").unwrap();
    ws.write_string(6, 0, "Total").unwrap();
    ws.write_formula(6, 1, Formula::new("=SUM(B5:B6)").set_result("2034.5"))
        .unwrap();

    let ws = wb.add_worksheet().set_name("Two tables").unwrap();
    ws.write_row(0, 0, ["Part", "Qty"]).unwrap();
    ws.write_string(1, 0, "Bolt").unwrap();
    ws.write_number(1, 1, 40).unwrap();
    ws.write_string(2, 0, "Nut").unwrap();
    ws.write_number(2, 1, 75).unwrap();
    ws.write_row(5, 0, ["Supplier", "Lead time (days)"]).unwrap();
    ws.write_string(6, 0, "Acme").unwrap();
    ws.write_number(6, 1, 14).unwrap();

    let ws = wb.add_worksheet().set_name("Inputs").unwrap();
    ws.write_string(0, 0, "Assumptions").unwrap();
    ws.write_string(1, 0, "Discount rate").unwrap();
    ws.write_number_with_format(1, 1, 0.08, &Format::new().set_num_format("0%"))
        .unwrap();
    ws.write_string(2, 0, "Model owner").unwrap();
    ws.write_string(2, 1, "Finance").unwrap();
    ws.write_string(3, 0, "Start").unwrap();
    let date = Format::new().set_num_format("yyyy-mm-dd");
    ws.write_datetime_with_format(3, 1, ExcelDateTime::from_ymd(2024, 3, 31).unwrap(), &date)
        .unwrap();

    let ws = wb.add_worksheet().set_name("Values").unwrap();
    ws.write_row(0, 0, ["Item", "Value"]).unwrap();
    ws.write_string(1, 0, "sum").unwrap();
    ws.write_formula(1, 1, Formula::new("=0.1+0.2").set_result("0.30000000000000004"))
        .unwrap();
    ws.write_string(2, 0, "code").unwrap();
    ws.write_number_with_format(2, 1, 123, &Format::new().set_num_format("00000"))
        .unwrap();
    ws.write_string(3, 0, "lookup").unwrap();
    ws.write_formula(3, 1, Formula::new("=NA()").set_result("#N/A"))
        .unwrap();
    ws.write_string(4, 0, "flag").unwrap();
    ws.write_boolean(4, 1, true).unwrap();
    ws.write_string(5, 0, "due").unwrap();
    ws.write_datetime_with_format(5, 1, ExcelDateTime::from_ymd(2024, 3, 31).unwrap(), &date)
        .unwrap();
    ws.write_string(6, 0, "margin").unwrap();
    ws.write_number_with_format(6, 1, 0.125, &Format::new().set_num_format("0.0%"))
        .unwrap();
    ws.write_string(7, 0, "price").unwrap();
    ws.write_number_with_format(7, 1, 1234.5, &Format::new().set_num_format("\"$\"#,##0.00"))
        .unwrap();
    ws.write_string(8, 0, "elapsed").unwrap();
    ws.write_number_with_format(8, 1, 27.5 / 24.0, &Format::new().set_num_format("[h]:mm:ss"))
        .unwrap();
    ws.write_string(9, 0, "big").unwrap();
    ws.write_number(9, 1, 1234567890.0).unwrap();

    let ws = wb.add_worksheet().set_name("Archive").unwrap();
    ws.write_row(0, 0, ["Year", "Revenue"]).unwrap();
    ws.write_row(1, 0, [2019.0, 5100.0]).unwrap();
    ws.set_hidden(true);

    let ws = wb.add_worksheet().set_name("Secret").unwrap();
    ws.write_string(0, 0, "do not index me").unwrap();
    ws.set_very_hidden(true);

    let ws = wb.add_worksheet().set_name("Wide").unwrap();
    for c in 0..150u16 {
        ws.write_string(0, c, format!("Measure number {c}")).unwrap();
        ws.write_number(1, c, f64::from(c) + 0.5).unwrap();
    }

    wb.define_name("DiscountRate", "=Inputs!$B$2").unwrap();
    wb.save(path).unwrap();
}

fn fixture(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    workbook(&path);
    (dir, path)
}

#[test]
fn workbook_outline_and_rows() {
    let (_dir, path) = fixture("model.xlsx");
    let s = run(&path);
    assert_eq!(s.title.as_deref(), Some("Quarterly model"));
    let text = s.text();
    // The concatenated blocks are the document text; blocks fit chunks.
    assert!(s.blocks.iter().all(|b| b.text.len() <= TABLE_BLOCK_BYTES + 2));
    assert!(s.blocks.iter().all(|b| b.text.ends_with("\n\n")));

    let sections = s.sections();
    let titles: Vec<(u8, &str)> = sections.iter().map(|(l, t)| (*l, t.as_str())).collect();
    assert_eq!(
        titles,
        [
            (1, "Sales"),
            (2, "Regional sales (A1:F7)"),
            (1, "Two tables"),
            (2, "A1:B3"),
            (2, "A6:B7"),
            (1, "Inputs"),
            (2, "Assumptions (A1:B4)"),
            (1, "Values"),
            (1, "Archive (hidden)"),
            (1, "Wide"),
            (1, "Defined names"),
        ]
    );
    assert!(text.contains("Regional sales\n\n"));
    assert!(
        text.contains(
            "Row 5: Region: EMEA | 2024 / Q1: 1234.5 | 2024 / Q2: 1100 | 2024 / Q3: 980.25 | 2024 / Q4: 1500\n"
        ),
        "{text}"
    );
    assert!(text.contains("Row 6: Region: APAC | 2024 / Q1: 800 | 2024 / Q2: 950 | 2024 / Q3: 1020 | 2024 / Q4: 1130 | Notes: new office in Q3\n"));
    assert!(text.contains("Row 7: Region: Total | 2024 / Q1: 2034.5\n"));
    assert!(text.contains("Row 2: Part: Bolt | Qty: 40\nRow 3: Part: Nut | Qty: 75\n"));
    assert!(text.contains("Row 7: Supplier: Acme | Lead time (days): 14\n"));
    assert!(text.contains("Discount rate: 8%\nModel owner: Finance\nStart: 2024-03-31\n"));
    for line in [
        "Row 2: Item: sum | Value: 0.3\n",
        "Row 3: Item: code | Value: 00123\n",
        "Row 4: Item: lookup | Value: #N/A\n",
        "Row 5: Item: flag | Value: TRUE\n",
        "Row 6: Item: due | Value: 2024-03-31\n",
        "Row 7: Item: margin | Value: 12.5%\n",
        "Row 8: Item: price | Value: 1234.5\n",
        "Row 9: Item: elapsed | Value: 27:30:00\n",
        "Row 10: Item: big | Value: 1234567890\n",
    ] {
        assert!(text.contains(line), "missing {line:?} in {text}");
    }
    assert!(text.contains("Row 2: Year: 2019 | Revenue: 5100\n"));
    assert!(!text.contains("do not index me"));
    assert!(text.contains("DiscountRate: Inputs!$B$2\n"), "{text}");
    assert!(s.notices.is_empty(), "{:?}", s.notices);

    // Row blocks carry their range as a label.
    let block = s
        .blocks
        .iter()
        .find(|b| b.text.starts_with("Row 2: Part: Bolt"))
        .unwrap();
    assert_eq!(block.label.as_deref(), Some("A2:B3"));
}

#[test]
fn wide_rows_are_sliced() {
    let (_dir, path) = fixture("model.xlsx");
    let text = run(&path).text();
    let wide: Vec<&str> = text.lines().filter(|l| l.starts_with("Row 2")).collect();
    let slices: Vec<&&str> = wide.iter().filter(|l| l.contains("Measure number")).collect();
    assert!(slices.len() >= 3, "{slices:?}");
    assert!(slices[0].starts_with("Row 2: Measure number 0: 0.5 | Measure number 1: 1.5"));
    assert!(
        slices[1..]
            .iter()
            .all(|l| l.starts_with("Row 2 (cont.): Measure number "))
    );
    assert!(slices.iter().all(|l| l.len() <= super::rows::ROW_SLICE_BYTES));
    assert!(text.contains("Measure number 149: 149.5"));
}

#[test]
fn size_cap_writes_a_truncation_block_and_notice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.xlsx");
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet().set_name("Data").unwrap();
    ws.write_row(0, 0, ["Id", "Name", "Amount"]).unwrap();
    for r in 1..3000u32 {
        ws.write_number(r, 0, f64::from(r)).unwrap();
        ws.write_string(r, 1, format!("customer {r}")).unwrap();
        ws.write_number(r, 2, f64::from(r) * 1.5).unwrap();
    }
    wb.add_worksheet()
        .set_name("Later")
        .unwrap()
        .write_string(0, 0, "x")
        .unwrap();
    wb.save(&path).unwrap();

    let s = run_limit(&path, 20_000);
    let text = s.text();
    assert!(text.len() < 22_000, "{}", text.len());
    let block = s
        .blocks
        .iter()
        .find(|b| b.text.contains("not indexed (size limit)"))
        .unwrap();
    assert!(block.text.starts_with("Rows "), "{}", block.text);
    assert!(
        block
            .text
            .ends_with("–3000 of sheet Data not indexed (size limit).\n\n"),
        "{}",
        block.text
    );
    let first: u32 = block.text[5..].split('–').next().unwrap().parse().unwrap();
    assert!(text.contains(&format!("Row {}: ", first - 1)));
    assert!(!text.contains(&format!("Row {first}: ")));
    assert!(text.contains("Sheet Later not indexed (size limit)."));
    assert_eq!(s.notices.len(), 1);
    assert!(s.notices[0].contains("Only the first"), "{:?}", s.notices);
}

/// A minimal xlsx written by hand: inline strings, a 1904 workbook, a date
/// style, and a formula without a cached result.
fn handmade(path: &Path) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default();
    let parts: [(&str, &str); 6] = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><workbookPr date1904="1"/><sheets><sheet name="Log" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        ),
        (
            "xl/styles.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            // 2024-03-31 is serial 43920 in the 1904 system.
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:C3"/><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Event</t></is></c><c r="B1" t="inlineStr"><is><t>Date</t></is></c><c r="C1" t="inlineStr"><is><t>Count</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Launch</t></is></c><c r="B2" s="1"><v>43920</v></c><c r="C2"><v>3</v></c></row><row r="3"><c r="A3" t="inlineStr"><is><t>Review</t></is></c><c r="B3" s="1"><v>43921.5</v></c><c r="C3"><f>C2*2</f></c></row></sheetData></worksheet>"#,
        ),
    ];
    for (name, body) in parts {
        zip.start_file(name, opts).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn dates_in_1904_workbooks_and_missing_formula_results() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.xlsx");
    handmade(&path);
    let s = run(&path);
    let text = s.text();
    assert_eq!(
        text,
        "Log\n\nRow 2: Event: Launch | Date: 2024-03-31 | Count: 3\nRow 3: Event: Review | Date: 2024-04-01 12:00\n\n"
    );
    assert_eq!(s.notices.len(), 1);
    assert!(
        s.notices[0].starts_with("1 formula cell has no saved result"),
        "{:?}",
        s.notices
    );
}

#[test]
fn encrypted_and_legacy_files_get_clear_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.xlsx");
    let magic = [0xD0u8, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let name: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
    std::fs::write(&path, [&magic[..], &[0u8; 64], &name[..]].concat()).unwrap();
    let mut s = Sink::default();
    let err = parse_with_limit(&path, &mut s, 1000).unwrap_err().to_string();
    assert!(err.contains("password-protected"), "{err}");

    let path = dir.path().join("broken.xls");
    std::fs::write(&path, b"not a workbook").unwrap();
    assert!(parse_with_limit(&path, &mut s, 1000).is_err());
}
