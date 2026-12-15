//! Scanned pages: detected, read by an OCR engine (a stand-in here), and then
//! searchable with page numbers and boxes; later re-indexing keeps the text.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use agentshelf_core::ocr::OcrEngine;
use agentshelf_core::read::{ReadRequest, ReadTarget};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::{PdfLine, TestEnv, pdfium_or_skip, write_pdf, write_scanned_pdf};

/// Returns canned model output, and counts calls.
struct FakeOcr(AtomicUsize);

impl OcrEngine for FakeOcr {
    fn model_id(&self) -> &str {
        "fake-ocr"
    }
    fn ocr_page(&self, _png: &[u8]) -> agentshelf_core::Result<String> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(format!(
            "title [100, 50, 600, 90]Settlement Agreement {n}\ntext [100, 120, 900, 200]The Participant shall receive a payment of seven hundred thousand dollars.\nimage [100, 300, 500, 400]\ntable [100, 450, 900, 550]<table><tr><td>Fee</td><td>1,250</td></tr></table>"
        ))
    }
}

fn setup(env: &TestEnv, pdfium: &pdfium_render::prelude::Pdfium) -> i64 {
    // Page 1 has text, pages 2-3 are scans.
    write_pdf(
        pdfium,
        &env.files().join("mixed.pdf"),
        &[vec![PdfLine::body("Cover page with real text.")]],
    );
    let scan = env.files().join("scan.pdf");
    write_scanned_pdf(pdfium, &scan, 3);
    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &env.files()).unwrap();
    let report = env.engine.sync(c.id, &mut |_| {}).unwrap();
    assert_eq!(report.failed, 0, "{report:?}");
    env.engine
        .documents(Some(c.id))
        .unwrap()
        .into_iter()
        .find(|d| d.path.ends_with("scan.pdf"))
        .unwrap()
        .id
}

#[test]
fn scanned_pages_are_found_read_and_become_searchable() {
    let Some(pdfium) = pdfium_or_skip() else { return };
    let env = TestEnv::new();
    let doc = setup(&env, pdfium);

    // Detected as scans (not blank), and nothing is searchable yet.
    let before = env
        .engine
        .documents(None)
        .unwrap()
        .into_iter()
        .find(|d| d.id == doc)
        .unwrap();
    assert_eq!((before.pages_without_text, before.blank_pages), (Some(3), Some(0)));
    let pending = env.engine.ocr_pending(None).unwrap();
    assert_eq!(pending.len(), 3);
    let q = SearchRequest {
        query: "seven hundred thousand dollars".into(),
        collection_id: None,
        document_id: None,
        mode: SearchMode::Words,
        limit: 5,
    };
    assert!(env.engine.search(&q).unwrap().hits.is_empty());

    let ocr = FakeOcr(AtomicUsize::new(0));
    let mut seen = Vec::new();
    let res = env
        .engine
        .run_ocr(
            &ocr,
            None,
            &mut |p, item| seen.push((p.pages_done, item.page_no)),
            &|| false,
        )
        .unwrap();
    assert_eq!(res.pages_done, 3);
    assert_eq!(seen, [(1, 1), (2, 2), (3, 3)]);

    // Now searchable, with page numbers, and the document's counts updated.
    let hits = env.engine.search(&q).unwrap().hits;
    // Each page is a title and one sentence, too little to stand alone, so
    // the pages may share chunks; together the hits cover all three.
    let pages: std::collections::BTreeSet<u32> = hits
        .iter()
        .flat_map(|h| h.page_start.unwrap_or(0)..=h.page_end.or(h.page_start).unwrap_or(0))
        .collect();
    assert!((1..=3).all(|p| pages.contains(&p)), "pages covered: {pages:?}");
    let after = env
        .engine
        .documents(None)
        .unwrap()
        .into_iter()
        .find(|d| d.id == doc)
        .unwrap();
    assert_eq!(after.pages_without_text, Some(0));
    assert!(env.engine.ocr_pending(None).unwrap().is_empty());

    // Tables flatten to readable rows, headings become outline entries, boxes are stored.
    let page2 = env
        .engine
        .read(&ReadRequest {
            target: ReadTarget::Pages {
                document_id: doc,
                first: 2,
                last: None,
            },
            context_bytes: 0,
            max_bytes: 10_000,
        })
        .unwrap();
    assert!(page2.text.contains("Settlement Agreement 2\n"), "{}", page2.text);
    assert!(page2.text.contains("Fee | 1,250"), "{}", page2.text);
    let outline = env.engine.outline(doc).unwrap();
    assert_eq!(outline.sections.len(), 3);
    let ocr_flags: Vec<i64> = {
        let c = env.engine.database().connection();
        let mut stmt = c
            .prepare("SELECT ocr FROM pages WHERE document_id = ?1 ORDER BY page_no")
            .unwrap();
        stmt.query_map([doc], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(ocr_flags, [1, 1, 1]);
    let boxes: String = env
        .engine
        .database()
        .connection()
        .query_row(
            "SELECT boxes FROM chunks WHERE document_id = ?1 AND page_start = 1",
            [doc],
            |r| r.get(0),
        )
        .unwrap();
    assert!(boxes.starts_with("[[1.0,"), "{boxes}");
    // Citations of recognized text say so.
    let cite = env.engine.citation(doc, hits[0].byte_start, hits[0].byte_end).unwrap();
    assert!(cite.ocr && cite.pages.iter().all(|p| p.ocr));

    // A second run has nothing to do and doesn't call the model again.
    let again = env.engine.run_ocr(&ocr, None, &mut |_, _| {}, &|| false).unwrap();
    assert_eq!(again.pages_done, 0);
    assert_eq!(ocr.0.load(Ordering::SeqCst), 3);
}

#[test]
fn stopping_keeps_finished_pages_and_resumes() {
    let Some(pdfium) = pdfium_or_skip() else { return };
    let env = TestEnv::new();
    let doc = setup(&env, pdfium);
    let ocr = FakeOcr(AtomicUsize::new(0));
    let count = std::cell::Cell::new(0);
    let first = env
        .engine
        .run_ocr(&ocr, Some(doc), &mut |_, _| count.set(count.get() + 1), &|| {
            count.get() >= 1
        })
        .unwrap();
    assert_eq!(first.pages_done, 1);
    assert_eq!(env.engine.ocr_pending(None).unwrap().len(), 2);
    let rest = env.engine.run_ocr(&ocr, Some(doc), &mut |_, _| {}, &|| false).unwrap();
    assert_eq!(rest.pages_done, 2);
}

#[test]
fn changed_files_drop_stale_ocr() {
    let Some(pdfium) = pdfium_or_skip() else { return };
    let env = TestEnv::new();
    let doc = setup(&env, pdfium);
    let ocr = FakeOcr(AtomicUsize::new(0));
    env.engine.run_ocr(&ocr, Some(doc), &mut |_, _| {}, &|| false).unwrap();
    // Replace the file with a different 2-page scan: old OCR must not apply.
    write_scanned_pdf(pdfium, &env.files().join("scan.pdf"), 2);
    env.engine.sync(1, &mut |_| {}).unwrap();
    assert_eq!(env.engine.ocr_pending(Some(doc)).unwrap().len(), 2);
}
