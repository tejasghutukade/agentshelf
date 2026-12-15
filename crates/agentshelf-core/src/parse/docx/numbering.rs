//! List numbering from `numbering.xml`, reproduced as Word shows it: "1.",
//! "3.2", "(a)", bullets. Each numbered paragraph also gets its clause path
//! ("3.2(a)"), built from the labels of its ancestor levels.

use std::collections::HashMap;

use super::styles::{Styles, on};
use crate::parse::xml::Node;

const LEVELS: usize = 9;

#[derive(Debug, Clone)]
struct Level {
    start: i64,
    fmt: String,
    /// `lvlText`, e.g. "%1.%2"; None draws no label.
    text: Option<String>,
    /// `lvlRestart` (1-based level after which this one restarts; 0 = never).
    restart: Option<u32>,
    is_lgl: bool,
    /// What follows the label: a tab or space (one space here) or nothing.
    suffix: &'static str,
    pstyle: Option<String>,
}

#[derive(Debug, Default)]
struct Abstract {
    levels: Vec<Option<Level>>,
    /// `numStyleLink`: the levels live in the abstract a numbering style uses.
    style_link: Option<String>,
}

#[derive(Debug, Default)]
struct Num {
    abs: String,
    starts: HashMap<usize, i64>,
    levels: HashMap<usize, Level>,
}

/// A numbered paragraph's label.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ListLabel {
    /// The label as shown, with its suffix: "(a) ", "• ", or "".
    pub prefix: String,
    /// Clause path for search, e.g. "3.2(a)" (None for bullets).
    pub path: Option<String>,
    pub ilvl: u8,
    pub bullet: bool,
}

#[derive(Debug, Default)]
pub(super) struct Numbering {
    abstracts: HashMap<String, Abstract>,
    nums: HashMap<String, Num>,
    /// Current value per (list instance, level).
    counters: HashMap<(String, usize), i64>,
}

fn val(node: Option<&Node>) -> Option<&str> {
    node.and_then(|n| n.attr("val"))
}

fn level(node: &Node) -> Option<(usize, Level)> {
    let ilvl: usize = node.attr("ilvl")?.trim().parse().ok()?;
    if ilvl >= LEVELS {
        return None;
    }
    let level = Level {
        start: val(node.child("start"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0),
        fmt: val(node.child("numFmt")).unwrap_or("decimal").to_string(),
        text: val(node.child("lvlText")).map(str::to_string),
        restart: val(node.child("lvlRestart")).and_then(|v| v.trim().parse().ok()),
        is_lgl: node.child("isLgl").is_some_and(on),
        suffix: match val(node.child("suff")) {
            Some("nothing") => "",
            _ => " ",
        },
        pstyle: val(node.child("pStyle")).map(str::to_string),
    };
    Some((ilvl, level))
}

impl Numbering {
    pub(super) fn from_xml(root: &Node) -> Self {
        let mut n = Numbering::default();
        for el in root.elements() {
            match el.name.as_str() {
                "abstractNum" => {
                    let Some(id) = el.attr("abstractNumId") else { continue };
                    let mut levels = vec![None; LEVELS];
                    for (i, l) in el.elements().filter(|e| e.name == "lvl").filter_map(level) {
                        levels[i].get_or_insert(l);
                    }
                    let style_link = val(el.child("numStyleLink")).map(str::to_string);
                    n.abstracts
                        .entry(id.to_string())
                        .or_insert(Abstract { levels, style_link });
                }
                "num" => {
                    let Some(id) = el.attr("numId") else { continue };
                    let Some(abs) = val(el.child("abstractNumId")) else {
                        continue;
                    };
                    let mut num = Num {
                        abs: abs.to_string(),
                        ..Num::default()
                    };
                    for o in el.elements().filter(|e| e.name == "lvlOverride") {
                        let Some(i) = o.attr("ilvl").and_then(|v| v.trim().parse::<usize>().ok()) else {
                            continue;
                        };
                        if i >= LEVELS {
                            continue;
                        }
                        if let Some(s) = val(o.child("startOverride")).and_then(|v| v.trim().parse().ok()) {
                            num.starts.insert(i, s);
                        }
                        if let Some((_, l)) = o.child("lvl").and_then(level) {
                            num.levels.insert(i, l);
                        }
                    }
                    n.nums.entry(id.to_string()).or_insert(num);
                }
                _ => {}
            }
        }
        n
    }

    /// The abstract numbering behind `num_id`, following `numStyleLink`.
    fn abstract_id(&self, num_id: &str, styles: &Styles) -> Option<String> {
        let mut abs = self.nums.get(num_id)?.abs.clone();
        for _ in 0..4 {
            let Some(link) = self.abstracts.get(&abs).and_then(|a| a.style_link.as_deref()) else {
                break;
            };
            let next = styles
                .numbering(Some(link))
                .0
                .and_then(|n| self.nums.get(n))
                .map(|n| n.abs.clone());
            match next {
                Some(next) if next != abs => abs = next,
                _ => break,
            }
        }
        Some(abs)
    }

    /// The level whose `pStyle` is `style` (a style that brings numbering
    /// without saying which level).
    pub(super) fn level_for_style(&self, num_id: &str, style: Option<&str>, styles: &Styles) -> Option<u8> {
        let style = style?;
        let abs = self.abstracts.get(&self.abstract_id(num_id, styles)?)?;
        abs.levels
            .iter()
            .position(|l| l.as_ref().and_then(|l| l.pstyle.as_deref()) == Some(style))
            .map(|i| i as u8)
    }

    /// Count a paragraph at (`num_id`, `ilvl`) and return its label.
    pub(super) fn number(&mut self, num_id: &str, ilvl: u8, styles: &Styles) -> Option<ListLabel> {
        if num_id.trim() == "0" {
            return None;
        }
        let abs_id = self.abstract_id(num_id, styles)?;
        let num = self.nums.get(num_id)?;
        let abs = self.abstracts.get(&abs_id)?;
        let levels: Vec<Option<Level>> = (0..LEVELS)
            .map(|i| num.levels.get(&i).or(abs.levels[i].as_ref()).cloned())
            .collect();
        let starts: Vec<i64> = (0..LEVELS)
            .map(|i| {
                num.starts
                    .get(&i)
                    .copied()
                    .or(levels[i].as_ref().map(|l| l.start))
                    .unwrap_or(0)
            })
            .collect();
        // A num that overrides its abstract is its own list (it restarts);
        // plain nums sharing an abstract continue one another.
        let instance = if num.starts.is_empty() && num.levels.is_empty() {
            format!("a{abs_id}")
        } else {
            format!("n{num_id}")
        };
        let ilvl = (ilvl as usize).min(LEVELS - 1);
        let lvl = levels[ilvl].clone()?;

        let key = (instance.clone(), ilvl);
        let value = self.counters.get(&key).map_or(starts[ilvl], |c| c + 1);
        self.counters.insert(key, value);
        for (m, l) in levels.iter().enumerate().skip(ilvl + 1) {
            let restart = l.as_ref().and_then(|l| l.restart).unwrap_or(m as u32);
            if restart != 0 && (ilvl as u32) < restart {
                self.counters.remove(&(instance.clone(), m));
            }
        }

        if lvl.fmt == "bullet" {
            return Some(ListLabel {
                prefix: "• ".into(),
                path: None,
                ilvl: ilvl as u8,
                bullet: true,
            });
        }
        let current: Vec<i64> = (0..LEVELS)
            .map(|k| self.counters.get(&(instance.clone(), k)).copied().unwrap_or(starts[k]))
            .collect();
        let ctx = Labels {
            levels: &levels,
            current: &current,
        };
        let label = ctx.label(ilvl);
        let prefix = if label.trim().is_empty() {
            String::new()
        } else {
            format!("{label}{}", lvl.suffix)
        };
        Some(ListLabel {
            prefix,
            path: ctx.path(ilvl, 0).filter(|p| !p.is_empty()),
            ilvl: ilvl as u8,
            bullet: false,
        })
    }
}

struct Labels<'a> {
    levels: &'a [Option<Level>],
    current: &'a [i64],
}

impl Labels<'_> {
    /// Level `k`'s label: its `lvlText` with %N filled in.
    fn label(&self, k: usize) -> String {
        let Some(lvl) = &self.levels[k] else {
            return String::new();
        };
        let Some(text) = &lvl.text else { return String::new() };
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '%'
                && let Some(d) = chars
                    .peek()
                    .and_then(|d| d.to_digit(10))
                    .filter(|d| (1..=9).contains(d))
            {
                chars.next();
                let j = d as usize - 1;
                let fmt = match &self.levels[j] {
                    Some(l) if !lvl.is_lgl || l.fmt == "decimalZero" => l.fmt.as_str(),
                    _ => "decimal",
                };
                out.push_str(&format_number(self.current[j], fmt));
            } else {
                out.push(c);
            }
        }
        out
    }

    /// Clause path of level `k`: the label (trailing "." trimmed), after the
    /// path of the level above the first level its text refers to.
    fn path(&self, k: usize, depth: usize) -> Option<String> {
        let lvl = self.levels[k].as_ref()?;
        if lvl.fmt == "bullet" || depth > LEVELS {
            return None;
        }
        let label = self.label(k);
        let label = label.trim().trim_end_matches('.').trim();
        let text = lvl.text.as_deref().unwrap_or_default();
        let lowest = (1..=9u8)
            .filter(|d| text.contains(&format!("%{d}")))
            .map(|d| d as usize - 1)
            .min()
            .unwrap_or(k)
            .min(k);
        let prefix = if lowest > 0 {
            self.path(lowest - 1, depth + 1).unwrap_or_default()
        } else {
            String::new()
        };
        Some(join_path(&prefix, label))
    }
}

fn join_path(prefix: &str, label: &str) -> String {
    match (prefix.chars().last(), label.chars().next()) {
        (Some(a), Some(b)) if a.is_alphanumeric() && b.is_alphanumeric() => format!("{prefix}.{label}"),
        _ => format!("{prefix}{label}"),
    }
}

/// A counter value in a `numFmt`; unknown formats are written as decimals.
pub(super) fn format_number(n: i64, fmt: &str) -> String {
    match fmt {
        "lowerLetter" | "upperLetter" if n > 0 => {
            let i = (n - 1) as usize;
            let c = (b'a' + (i % 26) as u8) as char;
            let s = c.to_string().repeat(i / 26 + 1);
            if fmt == "upperLetter" { s.to_uppercase() } else { s }
        }
        "lowerRoman" | "upperRoman" if n > 0 => {
            let s = roman(n);
            if fmt == "lowerRoman" { s.to_lowercase() } else { s }
        }
        "decimalZero" if (0..10).contains(&n) => format!("0{n}"),
        "none" => String::new(),
        _ => n.to_string(),
    }
}

fn roman(mut n: i64) -> String {
    const TABLE: [(i64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut s = String::new();
    for (v, r) in TABLE {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::xml;

    const NUMBERING: &str = r#"<w:numbering xmlns:w="w">
      <w:abstractNum w:abstractNumId="1">
        <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
        <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1.%2"/></w:lvl>
        <w:lvl w:ilvl="2"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="(%3)"/></w:lvl>
        <w:lvl w:ilvl="3"><w:start w:val="1"/><w:numFmt w:val="lowerRoman"/><w:lvlText w:val="(%4)"/><w:lvlRestart w:val="1"/></w:lvl>
      </w:abstractNum>
      <w:abstractNum w:abstractNumId="2">
        <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val=""/></w:lvl>
      </w:abstractNum>
      <w:abstractNum w:abstractNumId="3">
        <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="Article %1"/><w:suff w:val="nothing"/></w:lvl>
        <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimalZero"/><w:lvlText w:val="%1.%2"/><w:isLgl/></w:lvl>
      </w:abstractNum>
      <w:abstractNum w:abstractNumId="4"><w:numStyleLink w:val="LegalList"/></w:abstractNum>
      <w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num>
      <w:num w:numId="2"><w:abstractNumId w:val="2"/></w:num>
      <w:num w:numId="3"><w:abstractNumId w:val="3"/></w:num>
      <w:num w:numId="4"><w:abstractNumId w:val="1"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride></w:num>
      <w:num w:numId="5"><w:abstractNumId w:val="4"/></w:num>
      <w:num w:numId="6"><w:abstractNumId w:val="3"/></w:num>
    </w:numbering>"#;

    const STYLES: &str = r#"<w:styles xmlns:w="w">
      <w:style w:type="numbering" w:styleId="LegalList"><w:name w:val="Legal List"/><w:pPr><w:numPr><w:numId w:val="3"/></w:numPr></w:pPr></w:style>
    </w:styles>"#;

    fn setup() -> (Numbering, Styles) {
        (
            Numbering::from_xml(&xml::parse(NUMBERING).unwrap()),
            Styles::from_xml(&xml::parse(STYLES).unwrap()),
        )
    }

    fn labels(n: &mut Numbering, s: &Styles, seq: &[(&str, u8)]) -> Vec<(String, Option<String>)> {
        seq.iter()
            .map(|(id, l)| {
                let label = n.number(id, *l, s).unwrap();
                (label.prefix, label.path)
            })
            .collect()
    }

    #[test]
    fn multilevel_labels_and_clause_paths() {
        let (mut n, s) = setup();
        let got = labels(
            &mut n,
            &s,
            &[
                ("1", 0),
                ("1", 1),
                ("1", 2),
                ("1", 2),
                ("1", 1),
                ("1", 2),
                ("1", 0),
                ("1", 2),
            ],
        );
        let want = [
            ("1. ", "1"),
            ("1.1 ", "1.1"),
            ("(a) ", "1.1(a)"),
            ("(b) ", "1.1(b)"),
            ("1.2 ", "1.2"),
            ("(a) ", "1.2(a)"),
            ("2. ", "2"),
            ("(a) ", "2.1(a)"),
        ];
        for (g, w) in got.iter().zip(want) {
            assert_eq!((g.0.as_str(), g.1.as_deref()), (w.0, Some(w.1)));
        }
    }

    #[test]
    fn restarts_overrides_bullets_and_links() {
        let (mut n, s) = setup();
        // lvlRestart=1: level 3 restarts only after level 0, not level 1.
        let got = labels(
            &mut n,
            &s,
            &[("1", 3), ("1", 3), ("1", 1), ("1", 3), ("1", 0), ("1", 3)],
        );
        let prefixes: Vec<&str> = got.iter().map(|g| g.0.as_str()).collect();
        assert_eq!(prefixes, ["(i) ", "(ii) ", "1.1 ", "(iii) ", "1. ", "(i) "]);
        // startOverride makes a new list starting at 5.
        assert_eq!(n.number("4", 0, &s).unwrap().prefix, "5. ");
        assert_eq!(n.number("4", 0, &s).unwrap().prefix, "6. ");
        let bullet = n.number("2", 0, &s).unwrap();
        assert_eq!((bullet.prefix.as_str(), bullet.path, bullet.bullet), ("• ", None, true));
        assert!(n.number("0", 0, &s).is_none());
        // numStyleLink → abstract 3; suff nothing; isLgl writes decimals.
        let a = n.number("5", 0, &s).unwrap();
        assert_eq!((a.prefix.as_str(), a.path.as_deref()), ("Article I", Some("Article I")));
        let b = n.number("6", 1, &s).unwrap();
        assert_eq!((b.prefix.as_str(), b.path.as_deref()), ("1.01 ", Some("1.01")));
    }

    #[test]
    fn number_formats() {
        assert_eq!(format_number(28, "lowerLetter"), "bb");
        assert_eq!(format_number(3, "upperLetter"), "C");
        assert_eq!(format_number(14, "lowerRoman"), "xiv");
        assert_eq!(format_number(1994, "upperRoman"), "MCMXCIV");
        assert_eq!(format_number(7, "decimalZero"), "07");
        assert_eq!(format_number(7, "ordinalText"), "7");
        assert_eq!(format_number(7, "none"), "");
    }
}
