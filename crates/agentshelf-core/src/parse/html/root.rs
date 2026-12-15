//! What part of a page is content: the content root (main, a dominant
//! article, else body) and the elements dropped inside it (navigation,
//! sidebars, page headers and footers, dialogs, scripts, form controls,
//! hidden content, heading permalinks). No Readability-style scoring.

use scraper::{ElementRef, Node};

/// Elements whose content is never text: dropped wherever they are.
const ALWAYS_DROP: &[&str] = &[
    "script", "style", "template", "noscript", "iframe", "object", "embed", "button", "input", "select", "textarea",
    "head", "title", "meta", "link", "base", "noframes", "datalist", "option", "canvas", "audio", "video", "map", "rp",
    "frame",
];

/// ARIA roles that mark page chrome rather than content.
const CHROME_ROLES: &[&str] = &["navigation", "search", "banner", "contentinfo", "complementary"];

/// Share of the body's text a single article must hold to be the root.
const ARTICLE_SHARE: f64 = 0.6;

/// Which elements a walk drops besides [`ALWAYS_DROP`], hidden content and
/// permalinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Chrome {
    /// Drop navigation, sidebars, page headers/footers and dialogs.
    Drop,
    /// The whole-body fallback: drop only dialogs.
    Keep,
}

/// Whether `el` (and everything in it) is left out of the text.
pub(super) fn dropped(el: ElementRef, chrome: Chrome) -> bool {
    let name = el.value().name();
    if ALWAYS_DROP.contains(&name) || hidden(el) || dialog(el) {
        return true;
    }
    if name == "a" && permalink(el) {
        return true;
    }
    chrome == Chrome::Drop && page_chrome(el)
}

fn role(el: ElementRef) -> Option<String> {
    el.attr("role")
        .and_then(|r| r.split_ascii_whitespace().next())
        .map(str::to_ascii_lowercase)
}

fn dialog(el: ElementRef) -> bool {
    el.value().name() == "dialog" || matches!(role(el).as_deref(), Some("dialog" | "alertdialog"))
}

/// Navigation, sidebars, search, and header/footer of the page (not of an
/// article or section: those are content).
fn page_chrome(el: ElementRef) -> bool {
    match el.value().name() {
        "nav" | "aside" => return true,
        "header" | "footer" => {
            let in_content = el.ancestors().filter_map(ElementRef::wrap).any(|a| {
                matches!(a.value().name(), "article" | "section" | "main") || role(a).as_deref() == Some("main")
            });
            if !in_content {
                return true;
            }
        }
        _ => {}
    }
    role(el).is_some_and(|r| CHROME_ROLES.contains(&r.as_str()))
}

/// Hidden by attribute or inline style. Tab panels and the content of
/// `details` are kept: they are content the reader opens.
pub(super) fn hidden(el: ElementRef) -> bool {
    let v = el.value();
    let by_attr = v.attr("hidden").is_some_and(|h| !h.eq_ignore_ascii_case("until-found"))
        || v.attr("aria-hidden")
            .is_some_and(|a| a.trim().eq_ignore_ascii_case("true"))
        || v.attr("style").is_some_and(style_hides);
    if !by_attr {
        return false;
    }
    let exempt = role(el).as_deref() == Some("tabpanel")
        || v.name() == "details"
        || el
            .parent()
            .and_then(ElementRef::wrap)
            .is_some_and(|p| p.value().name() == "details");
    !exempt
}

fn style_hides(style: &str) -> bool {
    let s: String = style
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    s.split(';').any(|decl| {
        let decl = decl.trim_end_matches("!important");
        decl == "display:none" || decl == "visibility:hidden"
    })
}

/// A heading permalink: a link whose text is only ¶, #, § (or nothing but
/// an icon, for in-page links).
fn permalink(a: ElementRef) -> bool {
    let mut text = String::new();
    visible_text(a, &mut text);
    let t = text.trim();
    if t.is_empty() {
        return a.attr("href").is_some_and(|h| h.starts_with('#'))
            && !a
                .descendent_elements()
                .any(|e| e.value().name() == "img" && e.attr("alt").is_some_and(|alt| !alt.trim().is_empty()));
    }
    t.chars()
        .all(|c| matches!(c, '¶' | '#' | '§' | '\u{200b}' | '🔗') || c.is_whitespace())
}

/// Text of `el` outside `svg` (icon titles).
fn visible_text(el: ElementRef, out: &mut String) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) if e.name() != "svg" => {
                if let Some(c) = ElementRef::wrap(child) {
                    visible_text(c, out);
                }
            }
            _ => {}
        }
    }
}

/// Non-whitespace characters of readable text under `el`, skipping what is
/// always dropped and hidden content.
pub(super) fn text_len(el: ElementRef) -> usize {
    let mut n = 0;
    let mut stack = vec![el];
    while let Some(e) = stack.pop() {
        for child in e.children() {
            match child.value() {
                Node::Text(t) => n += t.chars().filter(|c| !c.is_whitespace()).count(),
                Node::Element(_) => {
                    if let Some(c) = ElementRef::wrap(child)
                        && !(ALWAYS_DROP.contains(&c.value().name()) || hidden(c))
                    {
                        stack.push(c);
                    }
                }
                _ => {}
            }
        }
    }
    n
}

/// The single `main` (or `[role=main]`); else the single `article`, or the
/// largest one when it holds most of the text; else `body`.
pub(super) fn content_root<'a>(body: ElementRef<'a>, body_len: usize) -> ElementRef<'a> {
    let visible = |e: &ElementRef| !e.ancestors().filter_map(ElementRef::wrap).any(hidden) && !hidden(*e);
    let mains: Vec<ElementRef> = body
        .descendent_elements()
        .filter(|e| e.value().name() == "main" || role(*e).as_deref() == Some("main"))
        .filter(visible)
        .collect();
    // A role=main inside main is the same region.
    let outer: Vec<ElementRef> = mains
        .iter()
        .copied()
        .filter(|m| !m.ancestors().filter_map(ElementRef::wrap).any(|a| mains.contains(&a)))
        .collect();
    if let [main] = outer.as_slice() {
        return *main;
    }
    let articles: Vec<ElementRef> = body
        .descendent_elements()
        .filter(|e| e.value().name() == "article")
        .filter(visible)
        .collect();
    match articles.as_slice() {
        [] => body,
        [one] => *one,
        many => {
            let (best, len) = many
                .iter()
                .map(|a| (*a, text_len(*a)))
                .max_by_key(|(_, n)| *n)
                .expect("non-empty");
            if body_len > 0 && len as f64 >= ARTICLE_SHARE * body_len as f64 {
                best
            } else {
                body
            }
        }
    }
}
