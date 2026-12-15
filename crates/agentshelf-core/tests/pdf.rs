//! End-to-end PDF tests on PDFs generated with PDFium (license-clean, with a
//! real text layer). Skipped when PDFium isn't available, unless
//! AGENTSHELF_REQUIRE_PDFIUM is set.

mod common;

use std::time::Instant;

use agentshelf_core::read::{MatchKind, ReadRequest, ReadTarget, VerifyRequest};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::{PdfLine, TestEnv, pdfium_or_skip, write_pdf};

fn index_pdf(env: &TestEnv, name: &str) -> (i64, agentshelf_core::ingest::DocumentInfo) {
    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &env.files().join(name)).unwrap();
    let report = env.engine.sync(c.id, &mut |_| {}).unwrap();
    assert_eq!(report.failed, 0, "{report:?}");
    let doc = env
        .engine
        .documents(Some(c.id))
        .unwrap()
        .into_iter()
        .find(|d| d.path.ends_with(name))
        .unwrap();
    (c.id, doc)
}

#[test]
fn pdf_pages_headings_boxes_and_scanned_pages() {
    let Some(pdfium) = pdfium_or_skip() else { return };
    let env = TestEnv::new();
    let pages = vec![
        vec![
            PdfLine::heading("Master Supply Agreement"),
            PdfLine::body("This agreement is made between the Supplier and the Buyer."),
            PdfLine::body("Payment terms are net thirty days from the invoice date."),
        ],
        vec![
            PdfLine::heading("Termination"),
            PdfLine::body("Either party may terminate this agreement with ninety days notice."),
            PdfLine::body("Force majeure events suspend obligations for their duration."),
        ],
        vec![], // no text and no images: a blank page, not one that needs OCR
    ];
    write_pdf(pdfium, &env.files().join("msa.pdf"), &pages);
    let (_, doc) = index_pdf(&env, "msa.pdf");
    assert_eq!(doc.page_count, Some(3));
    assert_eq!(doc.pages_without_text, Some(0));
    assert_eq!(doc.blank_pages, Some(1));

    let outline = env.engine.outline(doc.id).unwrap();
    let titles: Vec<_> = outline
        .sections
        .iter()
        .map(|s| (s.title.as_str(), s.page_start))
        .collect();
    assert_eq!(
        titles,
        vec![("Master Supply Agreement", Some(1)), ("Termination", Some(2))]
    );

    let hits = env
        .engine
        .search(&SearchRequest {
            query: "ninety days notice".into(),
            collection_id: None,
            document_id: None,
            mode: SearchMode::Words,
            limit: 5,
        })
        .unwrap()
        .hits;
    assert_eq!(hits[0].page_start, Some(2));
    assert!(hits[0].reference.contains("/p2#"));
    assert!(hits[0].section.ends_with("Termination"));

    // Boxes are stored for highlighting (page 2, inside the A4 page).
    let boxes: String = env
        .engine
        .database()
        .connection()
        .query_row(
            "SELECT boxes FROM chunks WHERE document_id = ?1 AND page_start = 2",
            [doc.id],
            |r| r.get(0),
        )
        .unwrap();
    let boxes: Vec<[f32; 5]> = serde_json::from_str(&boxes).unwrap();
    assert_eq!(boxes[0][0], 2.0);
    assert!(boxes[0][1] >= 70.0 && boxes[0][3] <= 595.0 && boxes[0][4] <= 842.0);

    let v = env
        .engine
        .verify_quote(&VerifyRequest {
            quote: "Force majeure events suspend obligations".into(),
            collection_id: None,
            document_id: None,
            max_locations: 3,
        })
        .unwrap();
    assert_eq!(v.match_kind, Some(MatchKind::Exact));
    assert_eq!(v.locations[0].page_start, Some(2));

    let page2 = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Pages {
                document_id: doc.id,
                first: 2,
                last: None,
            },
            context_bytes: 0,
            max_bytes: 10_000,
        })
        .unwrap();
    assert!(page2.text.starts_with("Termination\n"));
    assert_eq!((page2.page_start, page2.page_end), (Some(2), Some(2)));

    // Provenance for a citation: section path, the page with its size, the
    // chunk boxes on that page, and no OCR.
    let cite = env
        .engine
        .citation(doc.id, hits[0].byte_start, hits[0].byte_end)
        .unwrap();
    assert_eq!(cite.section_path.last().map(String::as_str), Some("Termination"));
    assert_eq!(cite.pages.len(), 1);
    assert_eq!(cite.pages[0].page_no, 2);
    assert!(cite.pages[0].width.unwrap() > 500.0 && cite.pages[0].has_text);
    assert!(!cite.ocr && !cite.pages[0].ocr);
    assert!(!cite.boxes.is_empty() && cite.boxes.iter().all(|b| b[0] == 2.0));

    let pages = env.engine.pages(doc.id).unwrap();
    assert_eq!(pages.len(), 3);
    assert!(!pages[2].has_text && !pages[2].has_images);

    let (file, kind) = env.engine.document_file(doc.id).unwrap();
    assert!(file.ends_with("msa.pdf"));
    assert_eq!(kind, "pdf");
}

/// The M1 exit check: a 1,000-page PDF is searchable with exact citations and
/// verify_quote passes on returned quotes.
#[test]
fn thousand_page_pdf() {
    let Some(pdfium) = pdfium_or_skip() else { return };
    let env = TestEnv::new();
    let words = [
        "ledger",
        "invoice",
        "shipment",
        "warranty",
        "liability",
        "audit",
        "pricing",
        "delivery",
    ];
    let pages: Vec<Vec<PdfLine>> = (1..=1000)
        .map(|p| {
            let mut lines = Vec::new();
            if p % 25 == 1 {
                lines.push(PdfLine::heading(format!("Chapter {}", p / 25 + 1)));
            }
            for l in 0..30 {
                let w = words[(p + l) % words.len()];
                lines.push(PdfLine::body(format!(
                    "Page {p} line {l}: the {w} record for account AC-{p:04}-{l:02} is reconciled."
                )));
            }
            lines
        })
        .collect();
    let started = Instant::now();
    write_pdf(pdfium, &env.files().join("big.pdf"), &pages);
    eprintln!("generated 1000-page PDF in {:?}", started.elapsed());

    let started = Instant::now();
    let (_, doc) = index_pdf(&env, "big.pdf");
    eprintln!("indexed in {:?}: {:?} chunks", started.elapsed(), doc.chunk_count);
    assert_eq!(doc.page_count, Some(1000));
    assert_eq!(doc.pages_without_text, Some(0));
    assert_eq!(env.engine.outline(doc.id).unwrap().sections.len(), 40);

    let started = Instant::now();
    let hits = env
        .engine
        .search(&SearchRequest {
            query: "AC-0777-13".into(),
            collection_id: None,
            document_id: None,
            mode: SearchMode::Auto,
            limit: 5,
        })
        .unwrap()
        .hits;
    eprintln!("search in {:?}", started.elapsed());
    assert_eq!(hits[0].page_start, Some(777), "{:?}", hits[0]);

    let read = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Ref {
                reference: hits[0].reference.clone(),
            },
            context_bytes: 0,
            max_bytes: 10_000,
        })
        .unwrap();
    let line = read
        .text
        .lines()
        .find(|l| l.contains("AC-0777-13"))
        .expect("cited text contains the account");
    let v = env
        .engine
        .verify_quote(&VerifyRequest {
            quote: line.into(),
            collection_id: None,
            document_id: None,
            max_locations: 3,
        })
        .unwrap();
    assert_eq!(v.match_kind, Some(MatchKind::Exact));
    assert_eq!(v.locations.len(), 1);
    assert_eq!(v.locations[0].page_start, Some(777));
}

/// A download cut off inside the final cross-reference table (no trailer, no
/// `%%EOF`) still indexes: the table is rebuilt from the objects.
#[test]
fn truncated_pdf_is_repaired() {
    let Some(pdfium) = pdfium_or_skip() else { return };
    let env = TestEnv::new();
    let pages = vec![
        vec![
            PdfLine::heading("Quarterly Report"),
            PdfLine::body("Revenue grew twelve percent."),
        ],
        vec![PdfLine::body("Operating margin was nineteen percent.")],
    ];
    let full = env.dir.path().join("full.pdf");
    write_pdf(pdfium, &full, &pages);
    let bytes = std::fs::read(&full).unwrap();
    let xref = bytes
        .windows(5)
        .rposition(|w| w == b"\nxref")
        .expect("classic xref table");
    std::fs::write(env.files().join("cut.pdf"), &bytes[..xref + 40]).unwrap();

    let (_, doc) = index_pdf(&env, "cut.pdf");
    assert_eq!(doc.status, "indexed");
    assert_eq!(doc.page_count, Some(2));
    let hits = env
        .engine
        .search(&SearchRequest {
            query: "nineteen percent".into(),
            collection_id: None,
            document_id: Some(doc.id),
            mode: SearchMode::Words,
            limit: 3,
        })
        .unwrap()
        .hits;
    let hit = hits.first().expect("the repaired text is searchable");
    assert!(
        hit.page_start.unwrap() <= 2 && hit.page_end.unwrap_or(2) >= 2,
        "{hit:?}"
    );
}

#[test]
fn repair_needs_a_catalog() {
    assert!(agentshelf_core::pdfium::repair(b"%PDF-1.4\n1 0 obj\n<< /Type /Page >>\nendobj\nxref\n0 2").is_none());
    let fixed = agentshelf_core::pdfium::repair(
        b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\nxref\n0 3\n0000",
    )
    .unwrap();
    let text = String::from_utf8(fixed).unwrap();
    assert!(text.contains("0000000009 00000 n"), "{text}");
    assert!(text.contains("/Root 1 0 R"));
    assert!(text.ends_with("%%EOF\n"));
}
