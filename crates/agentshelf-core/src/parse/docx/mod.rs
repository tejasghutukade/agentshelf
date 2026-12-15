//! Word (.docx, .docm, .dotx, .dotm) parser.
//!
//! The text is what Word shows with all tracked changes accepted: list
//! labels as on the page ("(a) "), field results rather than codes, footnote
//! markers `[n]` with the note right after its paragraph, text boxes after the
//! paragraph that anchors them. Headings come from style names ("heading N",
//! never the localized id) and outline levels; contracts without headings
//! fall back to bold, short, top-level numbered clauses. Endnotes, comments
//! and headers/footers close the document in their own sections. Word has no
//! reliable pages, so none are reported.

mod numbering;
mod styles;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use numbering::{ListLabel, Numbering};
use styles::{Styles, is_on, on};

use super::rich::{Emitter, Item, squash};
use super::xml::{self, Node, Package};
use super::{BlockKind, BlockSink};
use crate::error::Result;

/// The document notice when tracked changes were found.
pub(crate) const TRACKED_NOTICE: &str = "Has tracked changes: the accepted text is indexed.";

/// Longest quoted anchor in a comment line, in characters.
const MAX_ANCHOR_CHARS: usize = 200;

pub fn parse(path: &Path, sink: &mut dyn BlockSink) -> Result<()> {
    xml::reject_compound_file(path, "Word", ".docx")?;
    let mut pkg = Package::open(path)?;
    let main = pkg.main_part().unwrap_or_else(|| "word/document.xml".to_string());
    let doc = pkg.required(&main)?;
    let rels = pkg.relationships_of(&main);
    let mut part = |suffix: &str| xml::target_by_suffix(&rels, suffix).and_then(|t| pkg.xml(&t));
    let styles = part("/styles").map(|n| Styles::from_xml(&n)).unwrap_or_default();
    let numbering = part("/numbering").map(|n| Numbering::from_xml(&n)).unwrap_or_default();
    let footnotes = notes(part("/footnotes"), "footnote");
    let endnotes = notes(part("/endnotes"), "endnote");
    let comments = part("/comments");
    let headers: Vec<Node> = rels
        .iter()
        .filter(|(_, kind, _)| kind.ends_with("/header") || kind.ends_with("/footer"))
        .filter_map(|(_, _, target)| pkg.xml(target))
        .collect();
    let core_title = pkg.title();

    let mut w = Walker::new(
        &styles,
        numbering,
        footnotes.iter().map(|(id, n)| (id.clone(), n)).collect(),
    );
    let mut outs = Vec::new();
    if let Some(body) = doc.child("body") {
        w.blocks(body, &mut outs);
    }
    w.flush_carry(&mut outs);

    let has_heading = outs
        .iter()
        .any(|o| matches!(o, Out::Para(p) if p.heading.is_some() && !p.text.trim().is_empty()));
    let fallback_title = if has_heading {
        None
    } else {
        settle_fallback(&mut outs, w.body_size())
    };
    let mut items: Vec<Item> = outs.into_iter().map(Out::into_item).collect();

    // Endnotes, numbered in document order.
    let mut notes_items = Vec::new();
    for (_, note) in &endnotes {
        let text = w.note_text(note);
        if !text.is_empty() {
            notes_items.push(Item::para(format!("[{}] {text}", notes_items.len() + 1)));
        }
    }
    if !notes_items.is_empty() {
        items.push(Item::heading(1, "Endnotes"));
        items.extend(notes_items);
    }

    // Comments, with the text they're anchored to.
    let mut comment_items = Vec::new();
    for c in comments
        .iter()
        .flat_map(|c| c.elements())
        .filter(|c| c.name == "comment")
    {
        let body = w.note_text(c);
        if body.is_empty() {
            continue;
        }
        let who = c
            .attr("author")
            .map(squash)
            .filter(|a| !a.is_empty())
            .map_or(String::new(), |a| format!(" ({a})"));
        let anchor = c
            .attr("id")
            .and_then(|id| w.anchors.get(id))
            .map(|a| shorten(&squash(a)))
            .filter(|a| !a.is_empty());
        comment_items.push(Item::para(match anchor {
            Some(a) => format!("Comment{who} on \"{a}\": {body}"),
            None => format!("Comment{who}: {body}"),
        }));
    }
    if !comment_items.is_empty() {
        items.push(Item::heading(1, "Comments"));
        items.extend(comment_items);
    }

    // Headers and footers, each distinct line once, page numbers dropped.
    let mut seen = HashSet::new();
    let mut lines = Vec::new();
    for root in &headers {
        for o in w.nested(root, true) {
            if matches!(&o, Out::Para(p) if p.page_only) {
                continue;
            }
            let line = o.text();
            if !line.is_empty() && seen.insert(line.clone()) {
                lines.push(line);
            }
        }
    }
    if !lines.is_empty() {
        items.push(Item::heading(1, "Headers and footers"));
        items.push(Item::para(lines.join("\n")));
    }

    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let title = w
        .title
        .take()
        .or_else(|| core_title.filter(|t| !junk_title(t, stem)))
        .or(fallback_title);
    let tracked = w.tracked;
    let mut e = Emitter::start(sink, title.as_deref())?;
    if tracked {
        e.sink().notice(TRACKED_NOTICE);
    }
    for item in items {
        e.push(item)?;
    }
    Ok(())
}

/// Footnotes or endnotes by id, in document order, without the separators.
fn notes(root: Option<Node>, tag: &str) -> Vec<(String, Node)> {
    let Some(root) = root else { return Vec::new() };
    root.children
        .into_iter()
        .filter_map(|c| match c {
            xml::Child::El(n) if n.name == tag && n.attr("type").is_none_or(|t| t == "normal") => {
                Some((n.attr("id")?.to_string(), n))
            }
            _ => None,
        })
        .collect()
}

/// `dc:title` values Word fills in by itself.
fn junk_title(t: &str, stem: &str) -> bool {
    let t = t.trim();
    t.eq_ignore_ascii_case(stem.trim())
        || t.starts_with("Microsoft Word - ")
        || t.strip_prefix("Document")
            .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
}

fn shorten(s: &str) -> String {
    if s.chars().count() <= MAX_ANCHOR_CHARS {
        return s.to_string();
    }
    let cut: String = s.chars().take(MAX_ANCHOR_CHARS).collect();
    format!("{}…", cut.trim_end())
}

/// A body paragraph before headings are settled (the fallback needs the
/// whole document).
#[derive(Debug)]
struct Para {
    /// Text without the list label.
    text: String,
    heading: Option<u8>,
    list: Option<ListLabel>,
    /// All its visible text is bold.
    bold: bool,
    /// Only a page-number field (headers and footers).
    page_only: bool,
    /// Smallest run size of its visible text (half-points).
    size: Option<u32>,
    /// Inside a table (a one-column table's cells stay paragraphs).
    in_table: bool,
}

impl Para {
    fn plain(text: String) -> Self {
        Para {
            text,
            heading: None,
            list: None,
            bold: false,
            page_only: false,
            size: None,
            in_table: false,
        }
    }

    fn full(&self) -> String {
        match &self.list {
            Some(l) => format!("{}{}", l.prefix, self.text),
            None => self.text.clone(),
        }
    }
}

#[derive(Debug)]
enum Out {
    Para(Para),
    Item(Item),
}

impl Out {
    fn into_item(self) -> Item {
        let p = match self {
            Out::Item(i) => return i,
            Out::Para(p) => p,
        };
        let full = p.full();
        if let Some(level) = p.heading {
            return Item::heading(level, full);
        }
        match p.list {
            Some(l) => {
                let item = Item::text(BlockKind::List, full);
                match l.path {
                    Some(path) => item.with_label(path),
                    None => item,
                }
            }
            None => Item::para(full),
        }
    }

    /// One line of text (table cells, notes, headers).
    fn text(&self) -> String {
        match self {
            Out::Para(p) => squash(&p.full()),
            Out::Item(Item::Text { text, .. } | Item::Heading { text, .. }) => squash(text),
            Out::Item(Item::Table { header, rows }) => header
                .iter()
                .chain(rows)
                .map(|r| {
                    r.iter()
                        .map(|c| squash(c))
                        .filter(|c| !c.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|r| !r.is_empty())
                .collect::<Vec<_>>()
                .join("; "),
        }
    }
}

/// Run size a heading must reach, relative to the body size.
const HEADING_SIZE_RATIO: f64 = 1.15;
/// Above this share of paragraphs, large text is a style, not headings.
const MAX_SIZE_HEADING_SHARE: f64 = 0.4;

/// Headings for documents without heading styles, from direct formatting:
/// short paragraphs set larger than the body (ranked by size), and bold
/// numbered clauses one level below them. A lone largest first paragraph is
/// the title: it stays text and is returned.
fn settle_fallback(outs: &mut [Out], body: u32) -> Option<String> {
    let mut paras: Vec<&mut Para> = outs
        .iter_mut()
        .filter_map(|o| match o {
            Out::Para(p) if !p.full().trim().is_empty() => Some(p),
            _ => None,
        })
        .collect();
    let candidates: Vec<(Option<u32>, bool)> = paras.iter().map(|p| fallback_candidate(p, body)).collect();
    let by_size = candidates.iter().filter(|c| c.0.is_some()).count();
    let use_size = (by_size as f64) <= MAX_SIZE_HEADING_SHARE * paras.len() as f64;
    let big = |i: usize| if use_size { candidates[i].0 } else { None };

    let largest = (0..paras.len()).filter_map(big).max();
    let title_at = match (big(0), largest) {
        (Some(s), Some(l)) if s == l && (0..paras.len()).filter(|&i| big(i) == Some(l)).count() == 1 => Some(0),
        _ => None,
    };
    let mut ranked: Vec<u32> = (0..paras.len())
        .filter(|&i| Some(i) != title_at)
        .filter_map(big)
        .collect();
    ranked.sort_unstable_by(|a, b| b.cmp(a));
    ranked.dedup();
    let below = (ranked.len() + 1).min(6) as u8;

    for (i, p) in paras.iter_mut().enumerate() {
        if Some(i) == title_at {
            continue;
        }
        p.heading = match big(i) {
            Some(s) => ranked.iter().position(|r| *r == s).map(|l| (l + 1).min(6) as u8),
            None if candidates[i].1 => Some(below),
            None => None,
        };
    }
    title_at.map(|i| squash(&paras[i].full()))
}

/// (size when set larger than the body, bold and numbered) for a paragraph
/// short enough to be a heading.
fn fallback_candidate(p: &Para, body: u32) -> (Option<u32>, bool) {
    let full = squash(&p.full());
    let t = full.trim();
    let body_like = p.list.is_some() && (p.text.contains(". ") || p.text.split_whitespace().count() > 12);
    if p.in_table || t.is_empty() || t.chars().count() > 100 || t.ends_with(['.', ':', ';', ',']) || body_like {
        return (None, false);
    }
    let big = p.size.filter(|s| f64::from(*s) >= HEADING_SIZE_RATIO * f64::from(body));
    let numbered_list = p.list.as_ref().is_some_and(|l| !l.bullet && l.ilvl == 0);
    (big, p.bold && (numbered_list || section_number(t)))
}

/// Starts with a section number: "1.", "2.3", "4)", "Article 4", "Section IV".
fn section_number(t: &str) -> bool {
    let lower = t.to_lowercase();
    for word in ["article", "section", "clause", "part", "chapter", "schedule"] {
        if let Some(rest) = lower.strip_prefix(word)
            && rest.starts_with(' ')
        {
            let token = rest.split_whitespace().next().unwrap_or_default();
            let token = token.trim_end_matches(['.', ':', ')']);
            return !token.is_empty()
                && (token.chars().all(|c| c.is_ascii_digit() || c == '.')
                    || token.chars().all(|c| "ivxlc".contains(c)));
        }
    }
    let number: String = t.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let next = t[number.len()..].chars().next();
    number.starts_with(|c: char| c.is_ascii_digit())
        && number.len() <= 12
        && (number.contains('.') || next == Some(')'))
        && next.is_none_or(|c| c.is_whitespace() || c == ')')
}

fn flatten(outs: &[Out]) -> String {
    outs.iter()
        .map(Out::text)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FieldKind {
    Plain,
    /// TOC, INDEX: generated text that would repeat the document.
    Hidden,
    /// PAGE, NUMPAGES, SECTIONPAGES.
    Page,
}

fn field_kind(instr: &str) -> FieldKind {
    match instr
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
        .as_str()
    {
        "TOC" | "INDEX" => FieldKind::Hidden,
        "PAGE" | "NUMPAGES" | "SECTIONPAGES" => FieldKind::Page,
        _ => FieldKind::Plain,
    }
}

#[derive(Debug)]
struct Field {
    instr: String,
    /// Past `separate`: in the result.
    result: bool,
    kind: FieldKind,
}

/// The paragraph being read.
#[derive(Debug)]
struct ParaState {
    text: String,
    bold: bool,
    /// Visible text outside page-number fields.
    other: String,
    page_field: bool,
    /// Smallest run size of the visible text so far.
    min_size: Option<u32>,
}

impl ParaState {
    fn new() -> Self {
        ParaState {
            text: String::new(),
            bold: true,
            other: String::new(),
            page_field: false,
            min_size: None,
        }
    }
}

struct Walker<'a> {
    styles: &'a Styles,
    numbering: Numbering,
    footnotes: HashMap<String, &'a Node>,
    footnote_seq: u32,
    in_note: bool,
    /// Open complex fields; their state runs across paragraphs.
    fields: Vec<Field>,
    para: ParaState,
    open_comments: Vec<String>,
    /// Comment id → the text it is anchored to.
    anchors: HashMap<String, String>,
    tracked: bool,
    /// Text of a paragraph whose mark was deleted: it joins the next one.
    carry: String,
    /// Text of the first Title-style paragraph.
    title: Option<String>,
    /// Size of the run being read (half-points).
    run_size: u32,
    /// Characters of text per run size, for the body size.
    sizes: HashMap<u32, usize>,
    /// Tables we are inside.
    table_depth: usize,
}

impl<'a> Walker<'a> {
    fn new(styles: &'a Styles, numbering: Numbering, footnotes: HashMap<String, &'a Node>) -> Self {
        Walker {
            styles,
            numbering,
            footnotes,
            footnote_seq: 0,
            in_note: false,
            fields: Vec::new(),
            para: ParaState::new(),
            open_comments: Vec::new(),
            anchors: HashMap::new(),
            tracked: false,
            carry: String::new(),
            title: None,
            run_size: styles.default_size(),
            sizes: HashMap::new(),
            table_depth: 0,
        }
    }

    /// The most common run size, weighted by text length.
    fn body_size(&self) -> u32 {
        self.sizes
            .iter()
            .max_by_key(|(size, n)| (**n, std::cmp::Reverse(**size)))
            .map_or(self.styles.default_size(), |(size, _)| *size)
    }

    /// Block-level content: paragraphs, tables and their wrappers.
    fn blocks(&mut self, node: &Node, out: &mut Vec<Out>) {
        for el in node.elements() {
            match el.name.as_str() {
                "p" => self.paragraph(el, out),
                "tbl" => self.table(el, out),
                "sdt" => {
                    if let Some(c) = sdt_content(el) {
                        self.blocks(c, out);
                    }
                }
                "customXml" | "sdtContent" | "body" => self.blocks(el, out),
                "ins" | "moveTo" => {
                    self.tracked = true;
                    self.blocks(el, out);
                }
                "del" | "moveFrom" => self.tracked = true,
                "AlternateContent" => {
                    if let Some(c) = choose(el) {
                        self.blocks(c, out);
                    }
                }
                "commentRangeStart" | "commentRangeEnd" => self.comment_range(el),
                _ => {}
            }
        }
    }

    fn flush_carry(&mut self, out: &mut Vec<Out>) {
        let rest = std::mem::take(&mut self.carry);
        if !rest.trim().is_empty() {
            out.push(Out::Para(Para::plain(rest)));
        }
    }

    /// Read a part of the document on its own (a cell, text box, note,
    /// header), keeping the open paragraph aside. `fresh_fields` starts it
    /// outside any field.
    fn nested(&mut self, node: &Node, fresh_fields: bool) -> Vec<Out> {
        let para = std::mem::replace(&mut self.para, ParaState::new());
        let carry = std::mem::take(&mut self.carry);
        let fields = fresh_fields.then(|| std::mem::take(&mut self.fields));
        let mut out = Vec::new();
        self.blocks(node, &mut out);
        self.flush_carry(&mut out);
        self.carry = carry;
        if let Some(f) = fields {
            self.fields = f;
        }
        self.para = para;
        out
    }

    /// A footnote, endnote or comment as one line; footnote references
    /// inside it are not expanded.
    fn note_text(&mut self, note: &Node) -> String {
        let was = std::mem::replace(&mut self.in_note, true);
        let open = std::mem::take(&mut self.open_comments);
        let text = flatten(&self.nested(note, true));
        self.open_comments = open;
        self.in_note = was;
        text
    }

    fn paragraph(&mut self, p: &Node, out: &mut Vec<Out>) {
        let ppr = p.child("pPr");
        let own_style = ppr.and_then(|x| x.child("pStyle")).and_then(|s| s.attr("val"));
        let styles = self.styles;
        let style = styles.paragraph_style(own_style);
        let saved = std::mem::replace(&mut self.para, ParaState::new());
        let mut after = Vec::new();
        self.inline(p, style, &mut after);
        let state = std::mem::replace(&mut self.para, saved);
        if styles.is_toc(style) {
            out.extend(after);
            return;
        }
        let mut text = std::mem::take(&mut self.carry);
        text.push_str(&state.text);
        if ppr
            .and_then(|x| x.child("rPr"))
            .is_some_and(|r| r.child("del").is_some() || r.child("moveFrom").is_some())
        {
            // The paragraph mark was deleted: accepted, it joins the next.
            self.tracked = true;
            self.carry = text;
            out.extend(after);
            return;
        }
        let heading = match ppr.and_then(|x| x.child("outlineLvl")).and_then(|o| o.attr("val")) {
            Some(v) => v.trim().parse::<u8>().ok().filter(|l| *l < 9).map(|l| l + 1),
            None => styles.heading_level(style),
        };
        let list = self.list_label(ppr, style);
        if self.title.is_none() && styles.name(style) == Some("title") {
            let t = squash(&text);
            if !t.is_empty() {
                self.title = Some(t);
            }
        }
        let page_only = state.page_field
            && state
                .other
                .split(|c: char| !c.is_alphanumeric())
                .all(|w| w.is_empty() || w.eq_ignore_ascii_case("page") || w.eq_ignore_ascii_case("of"));
        out.push(Out::Para(Para {
            bold: state.bold && !text.trim().is_empty(),
            text,
            heading,
            list,
            page_only,
            size: state.min_size,
            in_table: self.table_depth > 0,
        }));
        out.extend(after);
    }

    fn list_label(&mut self, ppr: Option<&Node>, style: Option<&str>) -> Option<ListLabel> {
        let numpr = ppr.and_then(|x| x.child("numPr"));
        let attr = |name: &str| numpr.and_then(|n| n.child(name)).and_then(|n| n.attr("val"));
        let styles = self.styles;
        let (style_num, style_ilvl) = styles.numbering(style);
        let own_ilvl = attr("ilvl").and_then(|v| v.trim().parse::<u8>().ok());
        let (num_id, ilvl) = match attr("numId") {
            Some(id) => (id, own_ilvl),
            None => (style_num?, own_ilvl.or(style_ilvl)),
        };
        if num_id.trim() == "0" {
            return None;
        }
        let ilvl = ilvl
            .or_else(|| self.numbering.level_for_style(num_id, style, styles))
            .unwrap_or(0);
        self.numbering.number(num_id, ilvl, styles)
    }

    /// Inline content of a paragraph.
    fn inline(&mut self, node: &Node, style: Option<&str>, after: &mut Vec<Out>) {
        for el in node.elements() {
            match el.name.as_str() {
                "r" => self.run(el, style, after),
                "hyperlink" | "smartTag" | "customXml" | "bdo" | "dir" | "sdtContent" => {
                    self.inline(el, style, after);
                }
                "ins" | "moveTo" => {
                    self.tracked = true;
                    self.inline(el, style, after);
                }
                "del" | "moveFrom" => self.tracked = true,
                "sdt" => {
                    if let Some(c) = sdt_content(el) {
                        self.inline(c, style, after);
                    }
                }
                "fldSimple" => {
                    self.fields.push(Field {
                        instr: String::new(),
                        result: true,
                        kind: field_kind(el.attr("instr").unwrap_or_default()),
                    });
                    self.inline(el, style, after);
                    self.fields.pop();
                }
                "AlternateContent" => {
                    if let Some(c) = choose(el) {
                        self.inline(c, style, after);
                    }
                }
                "commentRangeStart" | "commentRangeEnd" => self.comment_range(el),
                "oMath" | "oMathPara" => {
                    let mut ts = Vec::new();
                    el.find_all("t", &mut ts);
                    let s: String = ts.iter().map(|t| xml::text_of(t)).collect();
                    self.put(&s, None);
                }
                _ => {}
            }
        }
    }

    fn run(&mut self, r: &Node, style: Option<&str>, after: &mut Vec<Out>) {
        let rpr = r.child("rPr");
        let bold = match rpr.and_then(|p| p.child("b")) {
            Some(b) => on(b),
            None => {
                let rstyle = rpr.and_then(|p| p.child("rStyle")).and_then(|s| s.attr("val"));
                rstyle
                    .and_then(|s| self.styles.bold(Some(s)))
                    .or_else(|| self.styles.bold(style))
                    .unwrap_or(false)
            }
        };
        let rstyle = rpr.and_then(|p| p.child("rStyle")).and_then(|s| s.attr("val"));
        self.run_size = rpr
            .and_then(styles::size)
            .or_else(|| rstyle.and_then(|s| self.styles.size(Some(s))))
            .or_else(|| self.styles.size(style))
            .unwrap_or_else(|| self.styles.default_size());
        self.run_content(r, bold, after);
    }

    fn run_content(&mut self, r: &Node, bold: bool, after: &mut Vec<Out>) {
        for el in r.elements() {
            match el.name.as_str() {
                "t" => self.put(&xml::text_of(el), Some(bold)),
                "tab" | "ptab" => self.put(" ", Some(bold)),
                "br" | "cr" => self.put("\n", Some(bold)),
                "noBreakHyphen" => self.put("-", Some(bold)),
                "instrText" => {
                    if let Some(f) = self.fields.last_mut()
                        && !f.result
                    {
                        f.instr.push_str(&xml::text_of(el));
                    }
                }
                "fldChar" => self.field_char(el),
                "footnoteReference" => self.footnote(el.attr("id"), after),
                "drawing" | "pict" | "object" => self.drawing(el, after),
                "AlternateContent" => {
                    if let Some(c) = choose(el) {
                        self.run_content(c, bold, after);
                    }
                }
                _ => {}
            }
        }
    }

    fn field_char(&mut self, el: &Node) {
        match el.attr("fldCharType") {
            Some("begin") => self.fields.push(Field {
                instr: String::new(),
                result: false,
                kind: FieldKind::Plain,
            }),
            Some("separate") => {
                if let Some(f) = self.fields.last_mut() {
                    f.result = true;
                    f.kind = field_kind(&f.instr);
                }
            }
            Some("end") => {
                self.fields.pop();
            }
            _ => {}
        }
    }

    /// Inside a field's instructions or a TOC/INDEX result.
    fn hidden(&self) -> bool {
        self.fields.iter().any(|f| !f.result || f.kind == FieldKind::Hidden)
    }

    /// Append visible text to the paragraph. `bold` is None for text that
    /// doesn't count for the bold-heading rule (markers, image labels).
    fn put(&mut self, s: &str, bold: Option<bool>) {
        if s.is_empty() || self.hidden() {
            return;
        }
        self.para.text.push_str(s);
        for id in &self.open_comments {
            self.anchors.entry(id.clone()).or_default().push_str(s);
        }
        let page = self.fields.iter().any(|f| f.kind == FieldKind::Page);
        if page {
            if !s.trim().is_empty() {
                self.para.page_field = true;
            }
        } else {
            self.para.other.push_str(s);
        }
        if let Some(bold) = bold
            && !s.trim().is_empty()
        {
            if !bold {
                self.para.bold = false;
            }
            let size = self.run_size;
            self.para.min_size = Some(self.para.min_size.map_or(size, |m| m.min(size)));
            *self.sizes.entry(size).or_default() += s.trim().chars().count();
        }
    }

    fn footnote(&mut self, id: Option<&str>, after: &mut Vec<Out>) {
        let Some(note) = id.and_then(|i| self.footnotes.get(i)).copied() else {
            return;
        };
        if self.in_note || self.hidden() {
            return;
        }
        self.footnote_seq += 1;
        let n = self.footnote_seq;
        self.put(&format!("[{n}]"), None);
        let text = self.note_text(note);
        after.push(Out::Item(Item::para(format!("[{n}] {text}"))));
    }

    /// Images (alt text) and text boxes (after the paragraph).
    fn drawing(&mut self, el: &Node, after: &mut Vec<Out>) {
        let mut props = Vec::new();
        let mut boxes = Vec::new();
        collect_drawing(el, &mut props, &mut boxes);
        for pr in props {
            let alt = [pr.attr("descr"), pr.attr("title")]
                .into_iter()
                .flatten()
                .map(squash)
                .find(|a| !a.is_empty());
            if let Some(alt) = alt {
                if self.para.text.chars().last().is_some_and(|c| !c.is_whitespace()) {
                    self.put(" ", None);
                }
                self.put(&format!("[Image: {alt}]"), None);
            }
        }
        for b in boxes {
            let outs = self.nested(b, false);
            after.extend(outs);
        }
    }

    fn comment_range(&mut self, el: &Node) {
        let Some(id) = el.attr("id") else { return };
        if el.name == "commentRangeStart" {
            if !self.open_comments.iter().any(|c| c == id) {
                self.open_comments.push(id.to_string());
            }
        } else {
            self.open_comments.retain(|c| c != id);
        }
    }

    fn table(&mut self, tbl: &Node, out: &mut Vec<Out>) {
        self.table_depth += 1;
        self.table_rows(tbl, out);
        self.table_depth -= 1;
    }

    fn table_rows(&mut self, tbl: &Node, out: &mut Vec<Out>) {
        let first_row = tbl
            .child("tblPr")
            .and_then(|p| p.child("tblLook"))
            .is_some_and(|l| match l.attr("firstRow") {
                Some(v) => is_on(v),
                None => l
                    .attr("val")
                    .and_then(|v| u32::from_str_radix(v.trim(), 16).ok())
                    .is_some_and(|v| v & 0x0020 != 0),
            });
        let mut trs = Vec::new();
        collect_rows(tbl, &mut trs);

        struct Row {
            header: bool,
            cells: Vec<String>,
            outs: Vec<Vec<Out>>,
        }
        let mut rows: Vec<Row> = Vec::new();
        // Grid column → text of the cell that started a vertical merge.
        let mut merged: HashMap<usize, String> = HashMap::new();
        for tr in trs {
            let trpr = tr.child("trPr");
            if trpr.is_some_and(|p| p.child("del").is_some()) {
                self.tracked = true;
                continue;
            }
            if trpr.is_some_and(|p| p.child("ins").is_some()) {
                self.tracked = true;
            }
            let header = trpr.and_then(|p| p.child("tblHeader")).is_some_and(on);
            let mut col: usize = trpr
                .and_then(|p| p.child("gridBefore"))
                .and_then(|g| g.attr("val"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let mut row = Row {
                header,
                cells: Vec::new(),
                outs: Vec::new(),
            };
            let mut tcs = Vec::new();
            collect_cells(tr, &mut tcs);
            for tc in tcs {
                let tcpr = tc.child("tcPr");
                let span: usize = tcpr
                    .and_then(|p| p.child("gridSpan"))
                    .and_then(|g| g.attr("val"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(1)
                    .max(1);
                let vmerge = tcpr
                    .and_then(|p| p.child("vMerge"))
                    .map(|v| v.attr("val").is_some_and(|v| v == "restart"));
                if vmerge == Some(false) {
                    row.cells.push(merged.get(&col).cloned().unwrap_or_default());
                    row.outs.push(Vec::new());
                } else {
                    let outs = self.nested(tc, false);
                    let text = flatten(&outs);
                    if vmerge == Some(true) {
                        merged.insert(col, text.clone());
                    } else {
                        merged.remove(&col);
                    }
                    row.cells.push(text);
                    row.outs.push(outs);
                }
                col += span;
            }
            rows.push(row);
        }

        if rows.iter().all(|r| r.cells.len() <= 1) {
            // A one-column table is a box of paragraphs.
            for row in rows {
                for outs in row.outs {
                    out.extend(outs);
                }
            }
            return;
        }
        let mut n_header = rows.iter().take_while(|r| r.header).count();
        if n_header == 0 && first_row && rows.len() > 1 {
            n_header = 1;
        }
        let header = match n_header {
            0 => None,
            1 => Some(rows[0].cells.clone()),
            n => {
                let width = rows[..n].iter().map(|r| r.cells.len()).max().unwrap_or(0);
                Some(
                    (0..width)
                        .map(|i| {
                            let parts: Vec<&str> = rows[..n]
                                .iter()
                                .filter_map(|r| r.cells.get(i).map(String::as_str))
                                .filter(|c| !c.trim().is_empty())
                                .collect();
                            parts.join(" ")
                        })
                        .collect(),
                )
            }
        };
        let body: Vec<Vec<String>> = rows.into_iter().skip(n_header).map(|r| r.cells).collect();
        out.push(Out::Item(Item::Table { header, rows: body }));
    }
}

/// The content of a content control, unless it shows placeholder text or
/// holds a table of contents.
fn sdt_content(sdt: &Node) -> Option<&Node> {
    if let Some(pr) = sdt.child("sdtPr") {
        if pr.child("showingPlcHdr").is_some_and(on) {
            return None;
        }
        let gallery = pr
            .find("docPartGallery")
            .and_then(|g| g.attr("val"))
            .unwrap_or_default();
        if gallery.to_ascii_lowercase().contains("table of contents") {
            return None;
        }
    }
    sdt.child("sdtContent")
}

/// `mc:AlternateContent`: the first Choice, or the Fallback when the Choice
/// has no text.
fn choose(alt: &Node) -> Option<&Node> {
    let choice = alt.child("Choice");
    let fallback = alt.child("Fallback");
    match (choice, fallback) {
        (Some(c), Some(f)) if !has_text(c) => Some(f),
        (Some(c), _) => Some(c),
        (None, f) => f,
    }
}

fn has_text(node: &Node) -> bool {
    node.elements().any(|e| {
        (e.name == "t" && !xml::text_of(e).trim().is_empty())
            || (e.name == "docPr" && (e.attr("descr").is_some() || e.attr("title").is_some()))
            || has_text(e)
    })
}

/// Image properties and text boxes in a drawing, without looking inside the
/// text boxes (they are read as their own blocks).
fn collect_drawing<'n>(node: &'n Node, props: &mut Vec<&'n Node>, boxes: &mut Vec<&'n Node>) {
    for e in node.elements() {
        match e.name.as_str() {
            "docPr" => props.push(e),
            "txbxContent" => boxes.push(e),
            "AlternateContent" => {
                if let Some(c) = choose(e) {
                    collect_drawing(c, props, boxes);
                }
            }
            _ => collect_drawing(e, props, boxes),
        }
    }
}

fn collect_rows<'n>(node: &'n Node, out: &mut Vec<&'n Node>) {
    for e in node.elements() {
        match e.name.as_str() {
            "tr" => out.push(e),
            "sdt" => {
                if let Some(c) = sdt_content(e) {
                    collect_rows(c, out);
                }
            }
            "customXml" | "sdtContent" | "ins" | "moveTo" => collect_rows(e, out),
            _ => {}
        }
    }
}

fn collect_cells<'n>(node: &'n Node, out: &mut Vec<&'n Node>) {
    for e in node.elements() {
        match e.name.as_str() {
            "tc" => out.push(e),
            "sdt" => {
                if let Some(c) = sdt_content(e) {
                    collect_cells(c, out);
                }
            }
            "customXml" | "sdtContent" => collect_cells(e, out),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
