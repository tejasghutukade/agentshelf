//! Walks the content tree into headings, paragraphs, code, lists and tables.
//!
//! Inline content collects into a paragraph with CSS-like whitespace
//! collapsing; a block-level element ends the paragraph. Inside list items
//! and table cells (`flat`), everything becomes lines of text: headings are
//! plain text there.

use scraper::{ElementRef, Node};

use super::root::{Chrome, dropped};
use super::table;
use crate::parse::BlockKind;

/// Elements that start a new block (CSS `display: block` and friends).
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "optgroup",
    "p",
    "plaintext",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
    "xmp",
];

/// Deeper than this, an element's text is taken as is (no structure), so a
/// pathological page cannot overflow the stack.
const MAX_DEPTH: usize = 200;

/// One piece of output, before it becomes blocks.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Out {
    Heading {
        level: u8,
        text: String,
        anchor: Option<String>,
    },
    Text(BlockKind, String),
    Table {
        header: Option<Vec<String>>,
        rows: Vec<Vec<String>>,
    },
}

impl Out {
    /// Non-whitespace characters, to compare how much text survived.
    pub(super) fn text_len(&self) -> usize {
        let count = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count();
        match self {
            Out::Heading { text, .. } | Out::Text(_, text) => count(text),
            Out::Table { header, rows } => header.iter().chain(rows).flat_map(|r| r.iter()).map(|c| count(c)).sum(),
        }
    }

    /// As lines of plain text (inside a list item or table cell).
    fn lines(&self) -> Vec<String> {
        match self {
            Out::Heading { text, .. } => vec![text.clone()],
            Out::Text(_, text) => text
                .lines()
                .map(str::trim_end)
                .filter(|l| !l.trim().is_empty())
                .map(str::to_string)
                .collect(),
            Out::Table { header, rows } => header
                .iter()
                .chain(rows)
                .map(|r| table::row_text(r))
                .filter(|l| !l.is_empty())
                .collect(),
        }
    }
}

/// Inline text being collected, whitespace collapsed as CSS does.
#[derive(Default)]
struct Inline(String);

impl Inline {
    fn text(&mut self, s: &str) {
        for c in s.chars() {
            match c {
                ' ' | '\t' | '\n' | '\r' | '\x0c' | '\u{a0}' => {
                    if !self.0.is_empty() && !self.0.ends_with([' ', '\n']) {
                        self.0.push(' ');
                    }
                }
                '\u{ad}' | '\u{200b}' | '\u{feff}' => {}
                c => self.0.push(c),
            }
        }
    }

    /// A `br`: a line break inside the block (at most one blank line).
    fn newline(&mut self) {
        let trimmed = self.0.trim_end_matches(' ').len();
        self.0.truncate(trimmed);
        if !self.0.ends_with("\n\n") {
            self.0.push('\n');
        }
    }

    fn take(&mut self) -> Option<String> {
        let s = std::mem::take(&mut self.0);
        let lines: Vec<&str> = s.lines().map(str::trim).collect();
        let first = lines.iter().position(|l| !l.is_empty())?;
        let last = lines.iter().rposition(|l| !l.is_empty())?;
        Some(lines[first..=last].join("\n"))
    }
}

pub(super) struct Walker {
    chrome: Chrome,
    /// Inside a list item or table cell: no headings, tables as lines.
    flat: bool,
    depth: usize,
    inline: Inline,
    pub(super) out: Vec<Out>,
}

impl Walker {
    pub(super) fn new(chrome: Chrome) -> Self {
        Self {
            chrome,
            flat: false,
            depth: 0,
            inline: Inline::default(),
            out: Vec::new(),
        }
    }

    /// Walk the content root (its own chrome rules do not apply to itself).
    pub(super) fn root(mut self, root: ElementRef) -> Vec<Out> {
        self.children(root);
        self.flush();
        self.out
    }

    fn flush(&mut self) {
        if let Some(text) = self.inline.take() {
            self.out.push(Out::Text(BlockKind::Paragraph, text));
        }
    }

    fn children(&mut self, el: ElementRef) {
        for child in el.children() {
            match child.value() {
                Node::Text(t) => self.inline.text(t),
                Node::Element(_) => {
                    if let Some(c) = ElementRef::wrap(child) {
                        self.element(c);
                    }
                }
                _ => {}
            }
        }
    }

    /// The text of `el`'s content as lines, walked flat.
    pub(super) fn lines(&self, el: ElementRef) -> Vec<String> {
        let mut w = Walker {
            chrome: self.chrome,
            flat: true,
            depth: self.depth + 1,
            inline: Inline::default(),
            out: Vec::new(),
        };
        w.children(el);
        w.flush();
        w.out.iter().flat_map(Out::lines).collect()
    }

    fn element(&mut self, el: ElementRef) {
        if dropped(el, self.chrome) {
            return;
        }
        let name = el.value().name();
        if self.depth >= MAX_DEPTH {
            for t in el.text() {
                self.inline.text(t);
            }
            return;
        }
        self.depth += 1;
        match name {
            "br" => self.inline.newline(),
            "img" | "area" => {
                if let Some(alt) = el.attr("alt").map(str::trim).filter(|a| !a.is_empty()) {
                    self.inline.text(" ");
                    self.inline.text(alt);
                    self.inline.text(" ");
                }
            }
            "svg" => {
                // An icon's accessible name.
                for t in el.child_elements().filter(|c| c.value().name() == "title") {
                    self.inline.text(" ");
                    for s in t.text() {
                        self.inline.text(s);
                    }
                    self.inline.text(" ");
                }
            }
            "pre" | "listing" | "xmp" | "plaintext" => {
                self.flush();
                let mut code = String::new();
                raw_text(el, self.chrome, &mut code, 0);
                self.out.push(Out::Text(BlockKind::Code, code));
            }
            "ul" | "ol" | "menu" | "dir" => {
                self.flush();
                let text = self.list(el);
                if !text.is_empty() {
                    self.out.push(Out::Text(BlockKind::List, text));
                }
            }
            "dl" => {
                self.flush();
                let text = self.definitions(el);
                if !text.is_empty() {
                    self.out.push(Out::Text(BlockKind::List, text));
                }
            }
            "table" if table::is_data(el) => {
                self.flush();
                let t = table::read(el, self);
                if let Some(caption) = t.caption {
                    self.out.push(Out::Text(BlockKind::Paragraph, caption));
                }
                if !t.rows.is_empty() || t.header.is_some() {
                    self.out.push(Out::Table {
                        header: t.header,
                        rows: t.rows,
                    });
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !self.flat => {
                self.flush();
                let text = self.lines(el).join(" ");
                if !text.trim().is_empty() {
                    self.out.push(Out::Heading {
                        level: name.as_bytes()[1] - b'0',
                        text,
                        anchor: anchor(el),
                    });
                }
            }
            _ if BLOCKS.contains(&name) => {
                self.flush();
                self.children(el);
                self.flush();
            }
            _ => self.children(el),
        }
        self.depth -= 1;
    }

    /// A list as text, at nesting level 0: `- ` or `N. ` markers, two more
    /// spaces per level.
    fn list(&self, el: ElementRef) -> String {
        let mut items = Vec::new();
        collect_items(el, self.chrome, &mut items, 0);
        let ordered = el.value().name() == "ol";
        let reversed = ordered && el.attr("reversed").is_some();
        let count = items.iter().filter(|i| matches!(i, Entry::Item(_))).count() as i64;
        let mut n = el
            .attr("start")
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(if reversed { count } else { 1 });
        let mut out: Vec<String> = Vec::new();
        for item in items {
            match item {
                Entry::Item(li) => {
                    if let Some(v) = li.attr("value").and_then(|v| v.trim().parse::<i64>().ok()) {
                        n = v;
                    }
                    let marker = if ordered { format!("{n}. ") } else { "- ".to_string() };
                    n += if reversed { -1 } else { 1 };
                    let lines = self.lines(li);
                    let mut lines = lines.iter();
                    match lines.next() {
                        Some(first) => out.push(format!("{marker}{first}")),
                        None => continue,
                    }
                    out.extend(lines.map(|l| format!("  {l}")));
                }
                // A list directly inside a list belongs to the item before it.
                Entry::Nested(list) => {
                    let text = self.list(list);
                    out.extend(text.lines().map(|l| format!("  {l}")));
                }
            }
        }
        out.join("\n")
    }

    /// `dl`: each term on its own line, each definition indented.
    fn definitions(&self, el: ElementRef) -> String {
        let mut out = Vec::new();
        let mut parts = Vec::new();
        collect_definitions(el, self.chrome, &mut parts, 0);
        for part in parts {
            let indent = if part.value().name() == "dd" { "  " } else { "" };
            out.extend(self.lines(part).into_iter().map(|l| format!("{indent}{l}")));
        }
        out.join("\n")
    }
}

enum Entry<'a> {
    Item(ElementRef<'a>),
    Nested(ElementRef<'a>),
}

/// The items of a list, looking through wrapper elements.
fn collect_items<'a>(el: ElementRef<'a>, chrome: Chrome, out: &mut Vec<Entry<'a>>, depth: usize) {
    for c in el.child_elements() {
        if dropped(c, chrome) {
            continue;
        }
        match c.value().name() {
            "li" => out.push(Entry::Item(c)),
            "ul" | "ol" | "menu" | "dir" => out.push(Entry::Nested(c)),
            _ if depth < 4 => collect_items(c, chrome, out, depth + 1),
            _ => {}
        }
    }
}

/// The `dt` and `dd` of a definition list (also inside `div` wrappers).
fn collect_definitions<'a>(el: ElementRef<'a>, chrome: Chrome, out: &mut Vec<ElementRef<'a>>, depth: usize) {
    for c in el.child_elements() {
        if dropped(c, chrome) {
            continue;
        }
        match c.value().name() {
            "dt" | "dd" => out.push(c),
            _ if depth < 4 => collect_definitions(c, chrome, out, depth + 1),
            _ => {}
        }
    }
}

/// Text of a `pre`, byte for byte (line breaks from `br`), minus dropped
/// elements, soft hyphens and zero-width spaces.
fn raw_text(el: ElementRef, chrome: Chrome, out: &mut String, depth: usize) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => out.extend(t.chars().filter_map(|c| match c {
                '\u{ad}' | '\u{200b}' | '\u{feff}' => None,
                '\u{a0}' => Some(' '),
                c => Some(c),
            })),
            Node::Element(_) => {
                let Some(c) = ElementRef::wrap(child) else { continue };
                if dropped(c, chrome) {
                    continue;
                }
                if c.value().name() == "br" {
                    out.push('\n');
                } else if depth < MAX_DEPTH {
                    raw_text(c, chrome, out, depth + 1);
                }
            }
            _ => {}
        }
    }
}

/// Where a link to a heading points: its id, else its parent section's,
/// else a named anchor right before (or inside) it.
fn anchor(h: ElementRef) -> Option<String> {
    let id = |e: ElementRef| {
        e.attr("id")
            .or_else(|| (e.value().name() == "a").then(|| e.attr("name")).flatten())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    if let Some(a) = id(h) {
        return Some(a);
    }
    if let Some(section) = h.parent().and_then(ElementRef::wrap)
        && section.value().name() == "section"
        && let Some(a) = id(section)
    {
        return Some(a);
    }
    let before = h
        .prev_siblings()
        .find(|n| !matches!(n.value(), Node::Text(t) if t.trim().is_empty()) && !n.value().is_comment())
        .and_then(ElementRef::wrap)
        .filter(|e| e.value().name() == "a");
    if let Some(a) = before.and_then(id) {
        return Some(a);
    }
    h.descendent_elements()
        .find(|e| e.value().name() == "a" && (e.attr("id").is_some() || e.attr("name").is_some()))
        .and_then(id)
}
