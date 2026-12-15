//! PowerPoint (.pptx, .pptm, .ppsx, .ppsm) parser.
//!
//! Each slide is a page (references carry `/pN`) and a section titled with
//! the slide's title, else "Slide N"; hidden slides are indexed and marked
//! "(hidden)" in the outline. PowerPoint's own section groups (p14) become
//! level-1 sections with the slides below them.
//!
//! On a slide, the title comes first, then shapes by position (top, then
//! left, z-order breaking ties); placeholders without a position of their own
//! take it from the slide layout, then the master. Groups are sorted as one
//! unit. Text never comes from layouts or masters, and slide numbers, dates,
//! footers and headers are skipped. Each paragraph is a line, indented two
//! spaces per level. Tables, chart data (a category × series table), SmartArt
//! node text and image alt text are included; speaker notes follow the slide
//! on the same page after a "Speaker notes:" line. Comments are skipped.

mod graphics;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use super::rich::{Emitter, Item, squash};
use super::xml::{self, Node, Package};
use super::{Block, BlockKind, BlockSink, PageInfo, SectionStart};
use crate::error::Result;

/// The line before a slide's speaker notes.
pub(crate) const NOTES_LABEL: &str = "Speaker notes:";

/// EMU (English Metric Units) per point.
const EMU_PER_POINT: f32 = 12_700.0;

/// 10 × 7.5 inches, PowerPoint's 4:3 default, when `p:sldSz` is missing.
const DEFAULT_SLIDE_SIZE: (f32, f32) = (9_144_000.0, 6_858_000.0);

/// Placeholders whose text is boilerplate repeated on every slide.
const SKIPPED_PLACEHOLDERS: [&str; 4] = ["sldNum", "dt", "ftr", "hdr"];

/// The `dc:title` PowerPoint fills in by itself.
const DEFAULT_TITLE: &str = "PowerPoint Presentation";

/// Relationships of a part: (id, type, resolved target).
type Rels = Vec<(String, String, String)>;

/// A shape's top-left corner in EMU: (y, x), so it sorts top-down first.
type Pos = (i64, i64);

pub fn parse(path: &Path, sink: &mut dyn BlockSink) -> Result<()> {
    xml::reject_compound_file(path, "PowerPoint", ".pptx")?;
    let mut pkg = Package::open(path)?;
    let main = pkg.main_part().unwrap_or_else(|| "ppt/presentation.xml".to_string());
    let pres = pkg.required(&main)?;
    let rels = pkg.relationships_of(&main);
    let (width, height) = slide_size(&pres);
    let entries = slide_list(path, &main, &pres, &rels);
    let groups = section_groups(&pres);

    let mut masters = Masters::default();
    let slides: Vec<Slide> = entries
        .iter()
        .map(|e| {
            e.part
                .as_deref()
                .map(|p| read_slide(&mut pkg, p, &mut masters))
                .unwrap_or_default()
        })
        .collect();
    let title = pkg
        .title()
        .filter(|t| !t.trim().eq_ignore_ascii_case(DEFAULT_TITLE))
        .or_else(|| slides.iter().find_map(|s| s.title.clone()));

    let mut e = Emitter::start(sink, title.as_deref())?;
    let mut open_group: Option<usize> = None;
    for (i, (entry, slide)) in entries.iter().zip(slides).enumerate() {
        let n = u32::try_from(i + 1).unwrap_or(u32::MAX);
        e.sink().page_start(n)?;
        e.set_page(Some(n));

        let mut sections = Vec::new();
        let level = if groups.is_empty() {
            1
        } else {
            let group = entry
                .id
                .as_ref()
                .and_then(|id| groups.iter().position(|g| g.slides.contains(id)));
            match group {
                Some(g) => {
                    if open_group != Some(g) {
                        sections.push(SectionStart {
                            level: 1,
                            title: groups[g].name.clone(),
                        });
                        open_group = Some(g);
                    }
                    2
                }
                None => {
                    open_group = None;
                    1
                }
            }
        };
        let mut name = slide.title.clone().unwrap_or_else(|| format!("Slide {n}"));
        if slide.hidden {
            name.push_str(" (hidden)");
        }
        sections.push(SectionStart { level, title: name });
        // The outline entries start here, before the slide's text, so that a
        // slide without any text still has its entry (and its page).
        let mut marker = Block::new(BlockKind::Heading, String::new());
        marker.page = Some(n);
        marker.sections = sections;
        e.sink().block(marker)?;

        let has_text = slide.has_text;
        for item in slide.items {
            e.push(item)?;
        }
        e.sink().page_end(PageInfo {
            page: n,
            width,
            height,
            has_text,
            has_images: false,
            ocr: false,
        })?;
    }
    e.set_page(None);
    Ok(())
}

/// Slide width and height in points.
fn slide_size(pres: &Node) -> (f32, f32) {
    let sz = pres.child("sldSz");
    let dim = |name: &str, default: f32| {
        sz.and_then(|s| s.attr(name))
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(default)
            / EMU_PER_POINT
    };
    (dim("cx", DEFAULT_SLIDE_SIZE.0), dim("cy", DEFAULT_SLIDE_SIZE.1))
}

/// One slide in presentation order.
#[derive(Debug, Default, Clone, PartialEq)]
struct Entry {
    /// The slide part, if the list names one.
    part: Option<String>,
    /// `p:sldId@id`, which p14 section groups refer to.
    id: Option<String>,
}

/// Slides in order: `p:sldIdLst`, else the slide parts by number.
fn slide_list(path: &Path, main: &str, pres: &Node, rels: &Rels) -> Vec<Entry> {
    if let Some(list) = pres.child("sldIdLst") {
        let entries: Vec<Entry> = list
            .elements()
            .filter(|n| n.name == "sldId")
            .map(|s| sld_id_entry(s, rels))
            .collect();
        if entries.iter().any(|e| e.part.is_some()) {
            return entries;
        }
    }
    let dir = main.rsplit_once('/').map_or("", |(d, _)| d);
    let prefix = if dir.is_empty() {
        "slides/slide".to_string()
    } else {
        format!("{dir}/slides/slide")
    };
    numbered_parts(path, &prefix)
        .into_iter()
        .map(|part| Entry {
            part: Some(part),
            id: None,
        })
        .collect()
}

/// `p:sldId` has two attributes whose local name is `id`: the slide id
/// (a number) and `r:id` (a relationship). Tell them apart by the rels.
fn sld_id_entry(s: &Node, rels: &Rels) -> Entry {
    let mut entry = Entry::default();
    for (k, v) in &s.attrs {
        if k != "id" {
            continue;
        }
        if let Some((_, _, target)) = rels.iter().find(|(id, kind, _)| id == v && kind.ends_with("/slide")) {
            entry.part = Some(target.clone());
        } else if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
            entry.id = Some(v.clone());
        }
    }
    entry
}

/// Parts named `<prefix>N.xml`, by N.
fn numbered_parts(path: &Path, prefix: &str) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(zip) = zip::ZipArchive::new(file) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, String)> = zip
        .file_names()
        .filter_map(|name| {
            let name = name.ok()?;
            let n = name.strip_prefix(prefix)?.strip_suffix(".xml")?;
            Some((n.parse().ok()?, name.to_string()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, name)| name).collect()
}

/// A PowerPoint section (p14 extension): a named run of slides.
#[derive(Debug, Clone, PartialEq)]
struct Group {
    name: String,
    /// `p:sldId@id` values.
    slides: Vec<String>,
}

fn section_groups(pres: &Node) -> Vec<Group> {
    let Some(list) = pres.child("extLst").and_then(|x| x.find("sectionLst")) else {
        return Vec::new();
    };
    list.elements()
        .filter(|n| n.name == "section")
        .map(|s| {
            let name = squash(s.attr("name").unwrap_or_default());
            let mut ids = Vec::new();
            if let Some(l) = s.child("sldIdLst") {
                ids = l
                    .elements()
                    .filter(|n| n.name == "sldId")
                    .filter_map(|n| n.attr("id").map(str::to_string))
                    .collect();
            }
            Group {
                name: if name.is_empty() {
                    "Untitled section".into()
                } else {
                    name
                },
                slides: ids,
            }
        })
        .filter(|g| !g.slides.is_empty())
        .collect()
}

/// A slide read and laid out, ready to emit.
#[derive(Debug, Default)]
struct Slide {
    title: Option<String>,
    hidden: bool,
    items: Vec<Item>,
    /// Any text besides image alt text (a picture-only slide is blank).
    has_text: bool,
}

fn read_slide(pkg: &mut Package, part: &str, masters: &mut Masters) -> Slide {
    let Some(root) = pkg.xml(part) else {
        return Slide::default();
    };
    let rels = pkg.relationships_of(part);
    let inherited = xml::target_by_suffix(&rels, "/slideLayout")
        .map(|layout| masters.layout(pkg, &layout))
        .unwrap_or_default();
    let notes = xml::target_by_suffix(&rels, "/notesSlide").and_then(|n| pkg.xml(&n));
    let mut ctx = Ctx {
        pkg,
        rels: &rels,
        inherited: &inherited,
    };
    let mut slide = Slide {
        hidden: root.attr("show").is_some_and(|v| matches!(v.trim(), "0" | "false")),
        ..Slide::default()
    };
    if let Some(tree) = root.child("cSld").and_then(|c| c.child("spTree")) {
        for shape in ctx.shapes(tree) {
            if slide.title.is_none() {
                slide.title = shape.title.clone();
            }
            slide.has_text |= shape.has_text;
            slide.items.extend(shape.items);
        }
    }
    if let Some(text) = notes.as_ref().map(notes_text).filter(|t| !t.trim().is_empty()) {
        slide.items.push(Item::para(NOTES_LABEL));
        slide.items.push(Item::para(text));
        slide.has_text = true;
    }
    slide
}

/// The body placeholder of a notes slide (not the slide image, number, etc.).
fn notes_text(root: &Node) -> String {
    let Some(tree) = root.child("cSld").and_then(|c| c.child("spTree")) else {
        return String::new();
    };
    let mut sps = Vec::new();
    tree.find_all("sp", &mut sps);
    sps.into_iter()
        .filter(|sp| placeholder(sp).is_some_and(|ph| ph.attr("type") == Some("body")))
        .filter_map(|sp| sp.child("txBody").map(text_body))
        .filter(|t| !t.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// One top-level shape (or group) of a slide, laid out.
#[derive(Debug)]
struct Shape {
    /// A title placeholder: sorts first; its text titles the slide.
    title: Option<String>,
    is_title: bool,
    pos: Option<Pos>,
    z: usize,
    items: Vec<Item>,
    has_text: bool,
}

impl Shape {
    fn key(&self) -> (bool, Pos, usize) {
        (!self.is_title, self.pos.unwrap_or((i64::MAX, i64::MAX)), self.z)
    }
}

/// What reading a slide's shapes needs.
struct Ctx<'a> {
    pkg: &'a mut Package,
    rels: &'a Rels,
    inherited: &'a Inherited,
}

impl Ctx<'_> {
    /// The shapes of a tree (slide or group), sorted for reading.
    fn shapes(&mut self, tree: &Node) -> Vec<Shape> {
        let mut out: Vec<Shape> = shape_children(tree)
            .into_iter()
            .enumerate()
            .filter_map(|(z, node)| self.shape(node, z))
            .collect();
        out.sort_by_key(Shape::key);
        out
    }

    fn shape(&mut self, node: &Node, z: usize) -> Option<Shape> {
        let mut shape = Shape {
            title: None,
            is_title: false,
            pos: None,
            z,
            items: Vec::new(),
            has_text: false,
        };
        match node.name.as_str() {
            "sp" => {
                let ph = placeholder(node);
                let kind = ph.map(|p| p.attr("type").unwrap_or("obj"));
                if kind.is_some_and(|k| SKIPPED_PLACEHOLDERS.contains(&k)) {
                    return None;
                }
                shape.is_title = matches!(kind, Some("title" | "ctrTitle"));
                shape.pos = offset(node.child("spPr")).or_else(|| ph.and_then(|p| self.inherited.position(p)));
                let text = node.child("txBody").map(text_body).unwrap_or_default();
                if text.trim().is_empty() {
                    return None;
                }
                shape.has_text = true;
                if shape.is_title {
                    shape.title = Some(squash(&text));
                    shape.items.push(Item::text(BlockKind::Heading, text));
                } else {
                    shape.items.push(Item::para(text));
                }
            }
            "grpSp" => {
                shape.pos = offset(node.child("grpSpPr"));
                for inner in self.shapes(node) {
                    shape.has_text |= inner.has_text;
                    shape.items.extend(inner.items);
                }
            }
            "graphicFrame" => {
                shape.pos = offset(Some(node));
                let data = node.child("graphic").and_then(|g| g.child("graphicData"))?;
                for el in shape_children(data) {
                    let items = match el.name.as_str() {
                        "tbl" => graphics::table(el).into_iter().collect(),
                        "chart" => self
                            .related(el.attr("id"))
                            .map(|c| graphics::chart(&c))
                            .unwrap_or_default(),
                        "relIds" => self
                            .related(el.attr("dm"))
                            .and_then(|d| graphics::smartart(&d))
                            .map(Item::para)
                            .into_iter()
                            .collect(),
                        _ => Vec::new(),
                    };
                    shape.has_text |= !items.is_empty();
                    shape.items.extend(items);
                }
            }
            "pic" => {
                shape.pos = offset(node.child("spPr"));
                let alt = node
                    .child("nvPicPr")
                    .and_then(|n| n.child("cNvPr"))
                    .and_then(alt_text)?;
                shape.items.push(Item::para(format!("[Image: {alt}]")));
            }
            _ => return None,
        }
        (!shape.items.is_empty()).then_some(shape)
    }

    /// A part related to the slide by relationship id, parsed.
    fn related(&mut self, id: Option<&str>) -> Option<Node> {
        let id = id?;
        let (_, _, target) = self.rels.iter().find(|(rid, _, _)| rid == id)?;
        let target = target.clone();
        self.pkg.xml(&target)
    }
}

/// Child elements of a shape tree, with `mc:AlternateContent` replaced by
/// its first Choice (else its Fallback): never both.
fn shape_children(tree: &Node) -> Vec<&Node> {
    let mut out = Vec::new();
    for el in tree.elements() {
        if el.name == "AlternateContent" {
            let pick = el.child("Choice").or_else(|| el.child("Fallback"));
            if let Some(pick) = pick {
                out.extend(shape_children(pick));
            }
        } else {
            out.push(el);
        }
    }
    out
}

/// A shape's `p:ph`, if it is a placeholder.
fn placeholder(sp: &Node) -> Option<&Node> {
    sp.elements()
        .find(|n| n.name.starts_with("nv") && n.name.ends_with("Pr"))?
        .child("nvPr")?
        .child("ph")
}

/// `a:xfrm/a:off` (or `p:xfrm/a:off` for graphic frames) under `props`.
fn offset(props: Option<&Node>) -> Option<Pos> {
    let off = props?.child("xfrm")?.child("off")?;
    let num = |k: &str| off.attr(k).and_then(|v| v.trim().parse::<i64>().ok());
    Some((num("y")?, num("x")?))
}

/// The alt text of a picture, unless decorative or Office's automatic
/// description.
fn alt_text(c_nv_pr: &Node) -> Option<String> {
    let decorative = c_nv_pr
        .find("decorative")
        .is_some_and(|d| d.attr("val").is_none_or(|v| matches!(v.trim(), "1" | "true")));
    if decorative {
        return None;
    }
    let descr = squash(c_nv_pr.attr("descr")?);
    let auto = descr.contains("Description automatically generated");
    (!descr.is_empty() && !auto).then_some(descr)
}

/// A text body: one line per paragraph, indented two spaces per level;
/// empty paragraphs dropped.
pub(super) fn text_body(tx: &Node) -> String {
    tx.elements()
        .filter(|p| p.name == "p")
        .map(paragraph)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn paragraph(p: &Node) -> String {
    let mut s = String::new();
    for el in p.elements() {
        match el.name.as_str() {
            "r" | "fld" => {
                if let Some(t) = el.child("t") {
                    s.push_str(&xml::text_of(t));
                }
            }
            "br" => s.push('\n'),
            _ => {}
        }
    }
    let s = s.replace(['\u{b}', '\r'], "\n");
    let level = p
        .child("pPr")
        .and_then(|pr| pr.attr("lvl"))
        .and_then(|l| l.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(8);
    if level == 0 || s.trim().is_empty() {
        return s;
    }
    let indent = "  ".repeat(level);
    format!("{indent}{}", s.replace('\n', &format!("\n{indent}")))
}

/// Placeholder positions of one layout or master.
#[derive(Debug, Default)]
struct Placeholders {
    /// (idx, type, position if the placeholder has one).
    list: Vec<(Option<String>, String, Option<Pos>)>,
}

impl Placeholders {
    fn from_part(root: &Node) -> Self {
        let mut list = Vec::new();
        if let Some(tree) = root.child("cSld").and_then(|c| c.child("spTree")) {
            for sp in shape_children(tree) {
                if let Some(ph) = placeholder(sp) {
                    list.push((
                        ph.attr("idx").map(str::to_string),
                        ph.attr("type").unwrap_or("obj").to_string(),
                        offset(sp.child("spPr")),
                    ));
                }
            }
        }
        Self { list }
    }

    fn by_idx(&self, idx: &str) -> Option<&(Option<String>, String, Option<Pos>)> {
        self.list.iter().find(|(i, _, _)| i.as_deref() == Some(idx))
    }

    fn by_type(&self, kind: &str) -> Option<&(Option<String>, String, Option<Pos>)> {
        self.list.iter().find(|(_, t, _)| t == kind)
    }
}

/// What a slide's placeholders inherit: its layout, then the master.
#[derive(Debug, Default)]
struct Inherited {
    layout: Placeholders,
    master: Rc<Placeholders>,
}

impl Inherited {
    fn position(&self, ph: &Node) -> Option<Pos> {
        let kind = ph.attr("type").unwrap_or("obj");
        let from_layout = ph
            .attr("idx")
            .and_then(|i| self.layout.by_idx(i))
            .or_else(|| self.layout.by_type(kind));
        if let Some((_, _, Some(pos))) = from_layout {
            return Some(*pos);
        }
        let kind = from_layout.map_or(kind, |(_, t, _)| t.as_str());
        self.master
            .by_type(kind)
            .or_else(|| self.master.by_type(master_type(kind)))
            .and_then(|(_, _, pos)| *pos)
    }
}

/// The master placeholder a layout or slide placeholder type falls back to.
fn master_type(kind: &str) -> &str {
    match kind {
        "ctrTitle" | "title" => "title",
        "subTitle" | "obj" | "body" | "tbl" | "chart" | "dgm" | "media" | "clipArt" | "pic" => "body",
        other => other,
    }
}

/// Layout and master placeholder positions, read once per part.
#[derive(Default)]
struct Masters {
    layouts: HashMap<String, Rc<Inherited>>,
    masters: HashMap<String, Rc<Placeholders>>,
}

impl Masters {
    fn layout(&mut self, pkg: &mut Package, layout: &str) -> Rc<Inherited> {
        if let Some(found) = self.layouts.get(layout) {
            return found.clone();
        }
        let root = pkg.xml(layout);
        let master_part = xml::target_by_suffix(&pkg.relationships_of(layout), "/slideMaster");
        let master = match master_part {
            Some(m) => self
                .masters
                .entry(m.clone())
                .or_insert_with(|| Rc::new(pkg.xml(&m).map(|r| Placeholders::from_part(&r)).unwrap_or_default()))
                .clone(),
            None => Rc::default(),
        };
        let inherited = Rc::new(Inherited {
            layout: root.map(|r| Placeholders::from_part(&r)).unwrap_or_default(),
            master,
        });
        self.layouts.insert(layout.to_string(), inherited.clone());
        inherited
    }
}
