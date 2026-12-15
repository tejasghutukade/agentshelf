//! End-to-end: index a workbook and CSV files, then use outline, search,
//! read and verify_quote against them.

mod common;

use agentshelf_core::Result;
use agentshelf_core::parse::{Block, BlockSink};
use agentshelf_core::read::{MatchKind, ReadRequest, ReadTarget, VerifyRequest};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::TestEnv;
use rust_xlsxwriter::{Format, FormatAlign, Formula, Workbook};

fn write_workbook(path: &std::path::Path) {
    let mut wb = Workbook::new();
    let center = Format::new().set_align(FormatAlign::Center);

    // A label/value form under a bold title (not a table with a header).
    let ws = wb.add_worksheet().set_name("Summary").unwrap();
    ws.write_string_with_format(0, 0, "Acme Retail — FY2025 financial model", &Format::new().set_bold())
        .unwrap();
    let pct = Format::new().set_num_format("0.0%");
    for (r, label) in [
        "Company",
        "Currency",
        "Prepared by",
        "Discount rate",
        "Tax rate",
        "Fiscal year",
        "Last updated",
    ]
    .into_iter()
    .enumerate()
    {
        ws.write_string(2 + r as u32, 0, label).unwrap();
    }
    ws.write_string(2, 1, "Acme Retail Inc.").unwrap();
    ws.write_string(3, 1, "USD thousands").unwrap();
    ws.write_string(4, 1, "Finance team").unwrap();
    ws.write_number_with_format(5, 1, 0.08, &pct).unwrap();
    ws.write_number_with_format(6, 1, 0.21, &pct).unwrap();
    ws.write_number(7, 1, 2025).unwrap();
    ws.write_datetime_with_format(
        8,
        1,
        rust_xlsxwriter::ExcelDateTime::from_ymd(2025, 11, 30).unwrap(),
        &Format::new().set_num_format("yyyy-mm-dd"),
    )
    .unwrap();

    let ws = wb.add_worksheet().set_name("Sales").unwrap();
    ws.write_string(0, 0, "Regional sales").unwrap();
    ws.merge_range(2, 0, 3, 0, "Region", &center).unwrap();
    ws.merge_range(2, 1, 2, 4, "2024", &center).unwrap();
    for (i, q) in ["Q1", "Q2", "Q3", "Q4"].iter().enumerate() {
        ws.write_string(3, 1 + i as u16, *q).unwrap();
    }
    ws.write_string(4, 0, "EMEA").unwrap();
    ws.write_row(4, 1, [1234.5, 1100.0, 980.25, 1500.0]).unwrap();
    ws.write_string(5, 0, "APAC").unwrap();
    ws.write_row(5, 1, [800.0, 950.0, 1020.0, 1130.0]).unwrap();
    ws.write_string(6, 0, "Total").unwrap();
    ws.write_formula(6, 1, Formula::new("=SUM(B5:B6)").set_result("2034.5"))
        .unwrap();

    let ws = wb.add_worksheet().set_name("Inventory").unwrap();
    ws.write_row(0, 0, ["Part", "Qty"]).unwrap();
    // Enough rows for several chunks.
    for r in 1..400u32 {
        ws.write_string(r, 0, format!("part-{r:04}")).unwrap();
        ws.write_number(r, 1, f64::from(r * 3)).unwrap();
    }
    ws.write_string(400, 0, "flux capacitor").unwrap();
    ws.write_number(400, 1, 1.21).unwrap();
    ws.write_row(403, 0, ["Supplier", "Lead time (days)"]).unwrap();
    // (Enough text that the table's chunk doesn't merge into the next
    // section's.)
    for (i, (name, days)) in [("Acme Widgets", 14), ("Borealis Fasteners", 30), ("Cobalt Supply", 21)]
        .into_iter()
        .enumerate()
    {
        ws.write_string(404 + i as u32, 0, name).unwrap();
        ws.write_number(404 + i as u32, 1, days).unwrap();
    }

    let ws = wb.add_worksheet().set_name("Inputs").unwrap();
    ws.write_string(0, 0, "Discount rate").unwrap();
    ws.write_number_with_format(0, 1, 0.08, &Format::new().set_num_format("0%"))
        .unwrap();
    ws.write_string(1, 0, "Model owner").unwrap();
    ws.write_string(1, 1, "Treasury").unwrap();
    ws.set_hidden(true);

    let ws = wb.add_worksheet().set_name("Scratch").unwrap();
    ws.write_string(0, 0, "zebra crossing").unwrap();
    ws.set_very_hidden(true);

    wb.define_name("DiscountRate", "=Inputs!$B$1").unwrap();
    wb.save(path).unwrap();
}

#[derive(Default)]
struct Collect {
    text: String,
}

impl BlockSink for Collect {
    fn start(&mut self, _title: Option<&str>) -> Result<()> {
        Ok(())
    }
    fn block(&mut self, block: Block) -> Result<()> {
        self.text.push_str(&block.text);
        Ok(())
    }
}

fn setup() -> (TestEnv, std::path::PathBuf) {
    let env = TestEnv::new();
    let files = env.files();
    write_workbook(&files.join("model.xlsx"));
    // UTF-16LE with a byte-order mark, `;`-separated.
    let csv = "Customer;City;Balance\nZoë Smith;Málaga;1.234,50\n\"Quoted\nName\";Oslo;7\nPhoebe;Lund;3\n";
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(csv.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(files.join("customers.csv"), bytes).unwrap();
    // windows-1252 tab-separated.
    std::fs::write(files.join("codes.tsv"), b"Code\tLabel\nK1\tCaf\xE9 cr\xE8me\nK2\tTea\n").unwrap();

    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &files).unwrap();
    let report = env.engine.sync(c.id, &mut |_| {}).unwrap();
    assert_eq!(report.failed, 0, "{report:?}");
    assert_eq!(report.added, 3, "{report:?}");
    (env, files)
}

fn search(env: &TestEnv, query: &str, mode: SearchMode) -> agentshelf_core::search::SearchResponse {
    env.engine
        .search(&SearchRequest {
            query: query.into(),
            collection_id: None,
            document_id: None,
            mode,
            limit: 10,
        })
        .unwrap()
}

fn read_ref(env: &TestEnv, reference: &str) -> agentshelf_core::read::ReadResponse {
    env.engine
        .read(&ReadRequest {
            target: ReadTarget::Ref {
                reference: reference.to_string(),
            },
            context_bytes: 0,
            max_bytes: 100_000,
        })
        .unwrap()
}

fn whole(env: &TestEnv, document_id: i64) -> String {
    env.engine
        .read(&ReadRequest {
            target: ReadTarget::Bytes {
                document_id,
                start: 0,
                end: None,
            },
            context_bytes: 0,
            max_bytes: 10_000_000,
        })
        .unwrap()
        .text
}

#[test]
fn workbook_outline_search_and_read() {
    let (env, files) = setup();
    let docs = env.engine.documents(None).unwrap();
    let book = docs.iter().find(|d| d.path.ends_with("model.xlsx")).unwrap();
    assert_eq!(book.status, "indexed");
    assert_eq!(book.notice, None);

    let outline = env.engine.outline(book.id).unwrap();
    let titles: Vec<(u8, &str)> = outline.sections.iter().map(|s| (s.level, s.title.as_str())).collect();
    assert_eq!(
        titles,
        [
            (1, "Summary"),
            (2, "Acme Retail — FY2025 financial model (A1:B9)"),
            (1, "Sales"),
            (2, "Regional sales (A1:E7)"),
            (1, "Inventory"),
            (2, "A1:B401"),
            (2, "A404:B407"),
            (1, "Inputs (hidden)"),
            (1, "Defined names"),
        ]
    );
    // Region sections nest under their sheet.
    assert_eq!(outline.sections[3].parent_id, Some(outline.sections[2].id));

    // The stored text is exactly what the parser produced.
    let mut parsed = Collect::default();
    agentshelf_core::parse::sheet::parse(&files.join("model.xlsx"), &mut parsed).unwrap();
    let stored = whole(&env, book.id);
    assert_eq!(stored, parsed.text);
    assert!(stored.contains(
        "Acme Retail — FY2025 financial model\n\n\
         Company: Acme Retail Inc.\nCurrency: USD thousands\nPrepared by: Finance team\n\
         Discount rate: 8%\nTax rate: 21%\nFiscal year: 2025\nLast updated: 2025-11-30\n\n"
    ));
    assert!(stored.contains("Row 5: Region: EMEA | 2024 / Q1: 1234.5 | 2024 / Q2: 1100"));
    assert!(stored.contains("Discount rate: 8%\nModel owner: Treasury\n"));
    assert!(stored.contains("DiscountRate: Inputs!$B$1"));
    assert!(!stored.contains("zebra"));

    // A row deep in a long table is found, and its section and range are in
    // the hit's heading.
    let hits = search(&env, "flux capacitor", SearchMode::Words);
    let top = &hits.hits[0];
    assert!(top.path.ends_with("model.xlsx"));
    assert!(top.section.contains("Inventory › A1:B401 › A"), "{}", top.section);
    let read = read_ref(&env, &top.reference);
    assert_eq!(&stored[read.byte_start as usize..read.byte_end as usize], read.text);
    assert!(
        read.text.contains("Row 401: Part: flux capacitor | Qty: 1.21\n"),
        "{}",
        read.text
    );

    let exact = search(&env, "Acme Widgets", SearchMode::Exact);
    assert_eq!(exact.hits.len(), 1);
    assert!(exact.hits[0].section.contains("A404:B407"), "{}", exact.hits[0].section);

    // A row line can be quoted as is.
    let v = env
        .engine
        .verify_quote(&VerifyRequest {
            quote: "Row 405: Supplier: Acme Widgets | Lead time (days): 14".into(),
            collection_id: None,
            document_id: Some(book.id),
            max_locations: 3,
        })
        .unwrap();
    assert_eq!(v.match_kind, Some(MatchKind::Exact));
}

#[test]
fn csv_files_are_decoded_and_numbered_like_excel() {
    let (env, files) = setup();
    let docs = env.engine.documents(None).unwrap();
    let customers = docs.iter().find(|d| d.path.ends_with("customers.csv")).unwrap();
    let text = whole(&env, customers.id);
    assert_eq!(
        text,
        "Row 2: Customer: Zoë Smith | City: Málaga | Balance: 1.234,50\n\
         Row 3: Customer: Quoted Name | City: Oslo | Balance: 7\n\
         Row 4: Customer: Phoebe | City: Lund | Balance: 3\n\n"
    );
    let mut parsed = Collect::default();
    agentshelf_core::parse::csv::parse(&files.join("customers.csv"), &mut parsed).unwrap();
    assert_eq!(parsed.text, text);

    let codes = docs.iter().find(|d| d.path.ends_with("codes.tsv")).unwrap();
    assert_eq!(
        whole(&env, codes.id),
        "Row 2: Code: K1 | Label: Café crème\nRow 3: Code: K2 | Label: Tea\n\n"
    );

    let hits = search(&env, "Málaga", SearchMode::Words);
    let top = &hits.hits[0];
    assert!(top.path.ends_with("customers.csv"));
    let read = read_ref(&env, &top.reference);
    assert!(read.text.contains("Row 2: Customer: Zoë Smith"));
}
