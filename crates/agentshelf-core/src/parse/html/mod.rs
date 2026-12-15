//! Web page (.html, .htm, .xhtml, .xht) parser.
//!
//! The text is the page's content as a reader sees it: the content root
//! (`main`, a dominant `article`, else `body`) without navigation, sidebars,
//! page header and footer, dialogs, scripts, form controls, hidden content
//! and heading permalinks. Headings become sections that carry their HTML
//! `id` as an anchor, so a link can open the spot. `pre` is kept byte for
//! byte, lists get `- ` / `N. ` markers, data tables become rows of cells
//! (layout tables are just containers). XHTML goes through the same HTML
//! parser.

mod encoding;
mod root;
mod table;
#[cfg(test)]
mod tests;
mod walk;

use std::path::Path;

use scraper::{ElementRef, Html, Selector};

use super::BlockSink;
use super::rich::{Emitter, Item, squash};
use crate::error::{Error, Result};
use root::Chrome;
use walk::{Out, Walker};

/// Larger pages are skipped (a saved page is rarely over a few MB).
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Below both of these, the content root lost too much: use the whole body.
const FALLBACK_SHARE: f64 = 0.25;
const FALLBACK_CHARS: usize = 500;

/// The document notice for a page whose text is drawn by scripts.
pub(crate) const JS_NOTICE: &str = "No readable text: this page is rendered by JavaScript.";

pub fn parse(path: &Path, sink: &mut dyn BlockSink) -> Result<()> {
    let io = |source| Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let size = std::fs::metadata(path).map_err(io)?.len();
    if size > MAX_FILE_BYTES {
        return Err(Error::Parse {
            path: path.to_path_buf(),
            message: format!(
                "the page is {} MB; web pages over {} MB are skipped",
                size / (1024 * 1024),
                MAX_FILE_BYTES / (1024 * 1024)
            ),
        });
    }
    let bytes = std::fs::read(path).map_err(io)?;
    parse_bytes(&bytes, sink)
}

pub(crate) fn parse_bytes(bytes: &[u8], sink: &mut dyn BlockSink) -> Result<()> {
    let text = encoding::decode(bytes);
    parse_str(&text, sink)
}

pub(crate) fn parse_str(source: &str, sink: &mut dyn BlockSink) -> Result<()> {
    let doc = Html::parse_document(source);
    let page_title = page_title(&doc);
    let any = |tag: &str| {
        let sel = Selector::parse(tag).expect("valid selector");
        doc.select(&sel).next().is_some()
    };
    // A frameset's text lives in its frames, which are separate files.
    if any("frameset") {
        Emitter::start(sink, page_title.as_deref())?;
        return Ok(());
    }
    let body_sel = Selector::parse("body").expect("valid selector");
    let body = doc.select(&body_sel).next().unwrap_or_else(|| doc.root_element());

    let outs = extract(body);
    let title = choose_title(&outs, page_title.as_deref());
    let mut e = Emitter::start(sink, title.as_deref())?;
    if outs.is_empty() && any("script") {
        e.sink().notice(JS_NOTICE);
    }
    for out in outs {
        match out {
            Out::Heading { level, text, anchor } => e.push_heading_with_anchor(level, &text, anchor)?,
            Out::Text(kind, text) => e.push(Item::text(kind, text))?,
            Out::Table { header, rows } => e.push(Item::Table { header, rows })?,
        }
    }
    Ok(())
}

/// The content of `body`: from its content root, or from the whole body
/// when the root kept too little.
fn extract(body: ElementRef) -> Vec<Out> {
    let body_len = root::text_len(body);
    let content = root::content_root(body, body_len);
    let outs = Walker::new(Chrome::Drop).root(content);
    let kept: usize = outs.iter().map(Out::text_len).sum();
    if (kept as f64) < FALLBACK_SHARE * body_len as f64 && kept < FALLBACK_CHARS {
        return Walker::new(Chrome::Keep).root(body);
    }
    outs
}

/// `<title>` (not an SVG's).
fn page_title(doc: &Html) -> Option<String> {
    let sel = Selector::parse("title").expect("valid selector");
    doc.select(&sel)
        .find(|t| {
            !t.ancestors()
                .filter_map(ElementRef::wrap)
                .any(|a| a.value().name() == "svg")
        })
        .map(|t| squash(&t.text().collect::<String>()))
        .filter(|t| !t.is_empty())
}

/// The h1 when there is exactly one; else `<title>`, without its site
/// suffix when an h1 begins it; else the first h1.
fn choose_title(outs: &[Out], page_title: Option<&str>) -> Option<String> {
    let h1s: Vec<String> = outs
        .iter()
        .filter_map(|o| match o {
            Out::Heading { level: 1, text, .. } => Some(squash(text)),
            _ => None,
        })
        .filter(|t| !t.is_empty())
        .collect();
    if let [only] = h1s.as_slice() {
        return Some(only.clone());
    }
    match page_title {
        Some(t) => {
            let begins = h1s.iter().any(|h| t.to_lowercase().starts_with(&h.to_lowercase()));
            Some(if begins {
                strip_site(t).to_string()
            } else {
                t.to_string()
            })
        }
        None => h1s.into_iter().next(),
    }
}

/// "How X works — Blog" → "How X works": drop the last ` | `, ` — `, ` – `,
/// ` - ` or ` · ` segment.
fn strip_site(title: &str) -> &str {
    let cut = [" | ", " — ", " – ", " - ", " · "]
        .iter()
        .filter_map(|sep| title.rfind(sep))
        .max();
    match cut {
        Some(i) if !title[..i].trim().is_empty() => title[..i].trim(),
        _ => title,
    }
}
