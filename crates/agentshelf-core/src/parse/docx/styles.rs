//! Paragraph and character styles from `styles.xml`: names, `basedOn`
//! chains, outline levels, numbering and bold. Styles are matched by their
//! `w:name` ("heading 1"), never by the id, which Word localizes
//! ("berschrift1").

use std::collections::{HashMap, HashSet};

use crate::parse::xml::Node;

/// Longest `basedOn` chain followed (Word itself allows far fewer).
const MAX_DEPTH: usize = 16;

#[derive(Debug, Default, Clone)]
pub(super) struct Style {
    /// `w:name`, lowercased.
    pub name: String,
    pub based_on: Option<String>,
    /// `w:outlineLvl` (0–9; 9 is body text).
    pub outline: Option<u8>,
    pub num_id: Option<String>,
    pub ilvl: Option<u8>,
    pub bold: Option<bool>,
    /// Run font size (`w:sz`), half-points.
    pub size: Option<u32>,
}

#[derive(Debug, Default)]
pub(super) struct Styles {
    map: HashMap<String, Style>,
    default_para: Option<String>,
    /// `docDefaults` run size, half-points.
    default_size: Option<u32>,
}

/// A toggle property (`<w:b/>`, `<w:tblHeader w:val="0"/>`): on unless its
/// value says off.
pub(super) fn on(node: &Node) -> bool {
    node.attr("val").is_none_or(is_on)
}

pub(super) fn is_on(v: &str) -> bool {
    !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "none")
}

/// A run-properties node's `w:sz` (half-points).
pub(super) fn size(rpr: &Node) -> Option<u32> {
    rpr.child("sz")?.attr("val")?.trim().parse().ok().filter(|s| *s > 0)
}

/// "heading 3" → 3.
fn heading_name(name: &str) -> Option<u8> {
    let n: u8 = name.strip_prefix("heading")?.trim().parse().ok()?;
    (1..=9).contains(&n).then_some(n)
}

impl Styles {
    pub(super) fn from_xml(root: &Node) -> Self {
        let mut styles = Styles {
            default_size: root
                .child("docDefaults")
                .and_then(|d| d.child("rPrDefault"))
                .and_then(|r| r.child("rPr"))
                .and_then(size),
            ..Styles::default()
        };
        for s in root.elements().filter(|e| e.name == "style") {
            let Some(id) = s.attr("styleId") else { continue };
            let ppr = s.child("pPr");
            let numpr = ppr.and_then(|p| p.child("numPr"));
            let style = Style {
                name: s
                    .child("name")
                    .and_then(|n| n.attr("val"))
                    .unwrap_or_default()
                    .trim()
                    .to_lowercase(),
                based_on: s.child("basedOn").and_then(|b| b.attr("val")).map(str::to_string),
                outline: ppr
                    .and_then(|p| p.child("outlineLvl"))
                    .and_then(|o| o.attr("val"))
                    .and_then(|v| v.trim().parse().ok()),
                num_id: numpr
                    .and_then(|n| n.child("numId"))
                    .and_then(|n| n.attr("val"))
                    .map(str::to_string),
                ilvl: numpr
                    .and_then(|n| n.child("ilvl"))
                    .and_then(|n| n.attr("val"))
                    .and_then(|v| v.trim().parse().ok()),
                bold: s.child("rPr").and_then(|r| r.child("b")).map(on),
                size: s.child("rPr").and_then(size),
            };
            let paragraph = s.attr("type").is_none_or(|t| t == "paragraph");
            if paragraph && s.attr("default").is_some_and(is_on) && styles.default_para.is_none() {
                styles.default_para = Some(id.to_string());
            }
            styles.map.entry(id.to_string()).or_insert(style);
        }
        styles
    }

    /// The paragraph's style id, or the default paragraph style.
    pub(super) fn paragraph_style<'a>(&'a self, id: Option<&'a str>) -> Option<&'a str> {
        id.or(self.default_para.as_deref())
    }

    /// A style and its `basedOn` ancestors, nearest first; cycle-safe.
    fn chain(&self, id: Option<&str>) -> Vec<&Style> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = id;
        while let Some(id) = cur {
            if out.len() >= MAX_DEPTH || !seen.insert(id) {
                break;
            }
            let Some(s) = self.map.get(id) else { break };
            out.push(s);
            cur = s.based_on.as_deref();
        }
        out
    }

    /// The style's own name (lowercased).
    pub(super) fn name(&self, id: Option<&str>) -> Option<&str> {
        self.map.get(id?).map(|s| s.name.as_str())
    }

    /// Heading level from the style: a "heading N" name or an outline level,
    /// nearest in the `basedOn` chain first.
    pub(super) fn heading_level(&self, id: Option<&str>) -> Option<u8> {
        for s in self.chain(id) {
            if let Some(n) = heading_name(&s.name) {
                return Some(n);
            }
            if matches!(s.name.as_str(), "title" | "subtitle" | "toc heading") {
                return None;
            }
            if let Some(o) = s.outline {
                return (o < 9).then_some(o + 1);
            }
        }
        None
    }

    /// Table-of-contents entry styles ("toc 1" … "toc 9").
    pub(super) fn is_toc(&self, id: Option<&str>) -> bool {
        self.name(id)
            .and_then(|n| n.strip_prefix("toc"))
            .is_some_and(|rest| rest.trim().parse::<u8>().is_ok())
    }

    /// Numbering inherited from the style chain: (numId, ilvl).
    pub(super) fn numbering(&self, id: Option<&str>) -> (Option<&str>, Option<u8>) {
        self.chain(id)
            .into_iter()
            .find(|s| s.num_id.is_some())
            .map_or((None, None), |s| (s.num_id.as_deref(), s.ilvl))
    }

    /// Run size set by the style chain, if any style in it says.
    pub(super) fn size(&self, id: Option<&str>) -> Option<u32> {
        self.chain(id).into_iter().find_map(|s| s.size)
    }

    /// The document's default run size (half-points; Word's own default is 24).
    pub(super) fn default_size(&self) -> u32 {
        self.default_size.unwrap_or(24)
    }

    /// Bold set by the style chain, if any style in it says.
    pub(super) fn bold(&self, id: Option<&str>) -> Option<bool> {
        self.chain(id).into_iter().find_map(|s| s.bold)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::xml;

    const STYLES: &str = r#"<w:styles xmlns:w="w">
      <w:style w:type="paragraph" w:default="1" w:styleId="Standard"><w:name w:val="Normal"/></w:style>
      <w:style w:type="paragraph" w:styleId="berschrift1"><w:name w:val="heading 1"/><w:basedOn w:val="Standard"/><w:rPr><w:b/></w:rPr></w:style>
      <w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="Überschrift 2"/></w:style>
      <w:style w:type="paragraph" w:styleId="Clause"><w:name w:val="Clause Head"/><w:basedOn w:val="berschrift1"/></w:style>
      <w:style w:type="paragraph" w:styleId="Outline"><w:name w:val="Side"/><w:pPr><w:outlineLvl w:val="2"/></w:pPr></w:style>
      <w:style w:type="paragraph" w:styleId="Body9"><w:name w:val="Body nine"/><w:basedOn w:val="berschrift1"/><w:pPr><w:outlineLvl w:val="9"/></w:pPr></w:style>
      <w:style w:type="paragraph" w:styleId="A"><w:name w:val="a"/><w:basedOn w:val="B"/></w:style>
      <w:style w:type="paragraph" w:styleId="B"><w:name w:val="b"/><w:basedOn w:val="A"/></w:style>
      <w:style w:type="paragraph" w:styleId="TOC1"><w:name w:val="toc 1"/></w:style>
      <w:style w:type="paragraph" w:styleId="List"><w:name w:val="List Clause"/><w:pPr><w:numPr><w:numId w:val="4"/></w:numPr></w:pPr></w:style>
    </w:styles>"#;

    #[test]
    fn headings_by_name_chain_and_outline_level() {
        let s = Styles::from_xml(&xml::parse(STYLES).unwrap());
        assert_eq!(s.heading_level(Some("berschrift1")), Some(1));
        // The id "Heading2" means nothing; the name is not "heading N".
        assert_eq!(s.heading_level(Some("Heading2")), None);
        assert_eq!(s.heading_level(Some("Clause")), Some(1));
        assert_eq!(s.heading_level(Some("Outline")), Some(3));
        assert_eq!(s.heading_level(Some("Body9")), None);
        assert_eq!(s.heading_level(Some("A")), None, "cycles end");
        assert_eq!(s.paragraph_style(None), Some("Standard"));
        assert!(s.is_toc(Some("TOC1")) && !s.is_toc(Some("Standard")));
        assert_eq!(s.numbering(Some("List")), (Some("4"), None));
        assert_eq!(s.bold(Some("Clause")), Some(true));
    }
}
