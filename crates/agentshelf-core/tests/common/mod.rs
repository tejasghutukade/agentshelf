//! Shared helpers for integration tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use agentshelf_core::{AppPaths, Engine};
use pdfium_render::prelude::*;

pub struct TestEnv {
    pub dir: tempfile::TempDir,
    pub engine: Engine,
}

impl TestEnv {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(&AppPaths::at(dir.path().join("data"))).unwrap();
        Self { dir, engine }
    }

    pub fn files(&self) -> PathBuf {
        let p = self.dir.path().join("files");
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

/// PDFium, or `None` to skip PDF tests locally. Set `AGENTSHELF_REQUIRE_PDFIUM=1`
/// (as CI does) to turn a missing library into a failure.
pub fn pdfium_or_skip() -> Option<&'static Pdfium> {
    match agentshelf_core::pdfium::get() {
        Ok(p) => Some(p),
        Err(e) if std::env::var_os("AGENTSHELF_REQUIRE_PDFIUM").is_some() => panic!("PDFium required: {e}"),
        Err(e) => {
            eprintln!("skipping PDF test: {e}");
            None
        }
    }
}

/// One line of text to place on a generated page.
pub struct PdfLine {
    pub text: String,
    pub size: f32,
}

impl PdfLine {
    pub fn heading(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            size: 20.0,
        }
    }
    pub fn body(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            size: 11.0,
        }
    }
}

/// Write a PDF with a real text layer: one `Vec<PdfLine>` per page, laid out
/// top to bottom. An empty page has no text layer (like a scanned page).
pub fn write_pdf(pdfium: &Pdfium, path: &Path, pages: &[Vec<PdfLine>]) {
    let mut doc = pdfium.create_new_pdf().unwrap();
    let font = doc.fonts_mut().helvetica();
    for lines in pages {
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4()).unwrap();
        // Regenerate the content stream once per page, not after every object.
        page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
        let mut y = 780.0f32;
        for line in lines {
            y -= line.size * 1.5;
            page.objects_mut()
                .create_text_object(
                    PdfPoints::new(72.0),
                    PdfPoints::new(y),
                    &line.text,
                    font,
                    PdfPoints::new(line.size),
                )
                .unwrap();
        }
        page.regenerate_content().unwrap();
    }
    doc.save_to_file(path).unwrap();
}

/// Write a PDF whose pages are images only (like a scan): no text layer, one
/// page-sized picture each. Page `i` is filled with grey level `i * 40`.
pub fn write_scanned_pdf(pdfium: &Pdfium, path: &Path, pages: usize) {
    let mut doc = pdfium.create_new_pdf().unwrap();
    for i in 0..pages {
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4()).unwrap();
        let img =
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(200, 280, image::Rgb([(i * 40) as u8; 3])));
        let obj = PdfPageImageObject::new_with_size(&doc, &img, PdfPoints::new(595.0), PdfPoints::new(842.0)).unwrap();
        page.objects_mut().add_image_object(obj).unwrap();
    }
    doc.save_to_file(path).unwrap();
}
