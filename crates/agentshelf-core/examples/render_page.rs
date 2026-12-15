//! Render one PDF page to a PNG: `cargo run -p agentshelf-core --example render_page -- file.pdf PAGE out.png [width_px]`
use pdfium_render::prelude::*;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pdfium = agentshelf_core::pdfium::get().expect("pdfium");
    let doc = pdfium.load_pdf_from_file(&a[1], None).expect("open");
    let page = doc.pages().get(a[2].parse::<i32>().unwrap() - 1).expect("page");
    let width: i32 = a.get(4).and_then(|w| w.parse().ok()).unwrap_or(1024);
    let img = page
        .render_with_config(
            &PdfRenderConfig::new()
                .set_target_width(width)
                .set_maximum_height(width * 2),
        )
        .expect("render")
        .as_image()
        .expect("image");
    img.save(&a[3]).expect("save");
    println!("{}x{}", img.width(), img.height());
}
