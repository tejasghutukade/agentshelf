//! A small XML tree for Office files (Word, PowerPoint): parts are read whole
//! from the zip and walked as elements and text. Names are local (`w:p` is
//! `p`), entities are resolved, and whitespace inside text is kept.

use std::io::Read;
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::error::{Error, Result};

#[derive(Debug, Clone, Default)]
pub(crate) struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Child>,
}

#[derive(Debug, Clone)]
pub(crate) enum Child {
    El(Node),
    Text(String),
}

impl Node {
    /// An attribute by local name (`w:val` is `val`).
    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub(crate) fn elements(&self) -> impl Iterator<Item = &Node> {
        self.children.iter().filter_map(|c| match c {
            Child::El(n) => Some(n),
            Child::Text(_) => None,
        })
    }

    /// The first child element with this local name.
    pub(crate) fn child(&self, name: &str) -> Option<&Node> {
        self.elements().find(|n| n.name == name)
    }

    /// The first descendant element with this local name (depth first).
    pub(crate) fn find(&self, name: &str) -> Option<&Node> {
        for n in self.elements() {
            if n.name == name {
                return Some(n);
            }
            if let Some(found) = n.find(name) {
                return Some(found);
            }
        }
        None
    }

    /// All descendant elements with this local name, in document order,
    /// without descending into matches.
    pub(crate) fn find_all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        for n in self.elements() {
            if n.name == name {
                out.push(n);
            } else {
                n.find_all(name, out);
            }
        }
    }
}

/// Parse an XML document into its root element.
pub(crate) fn parse(xml: &str) -> Result<Node> {
    let bad = |e: String| Error::Parse {
        path: Default::default(),
        message: format!("XML: {e}"),
    };
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<Node> = vec![Node::default()];
    loop {
        match reader.read_event().map_err(|e| bad(e.to_string()))? {
            Event::Start(e) => stack.push(element(&e)),
            Event::Empty(e) => {
                let node = element(&e);
                if let Some(top) = stack.last_mut() {
                    top.children.push(Child::El(node));
                }
            }
            Event::End(_) => {
                if stack.len() > 1 {
                    let node = stack.pop().unwrap_or_default();
                    if let Some(top) = stack.last_mut() {
                        top.children.push(Child::El(node));
                    }
                }
            }
            Event::Text(t) => push_text(&mut stack, &t.xml10_content()),
            Event::CData(t) => push_text(&mut stack, &t),
            Event::GeneralRef(r) => {
                let resolved = match r.resolve_char_ref() {
                    Ok(Some(c)) => c.to_string(),
                    _ => match r.xml10_content().as_ref() {
                        "amp" => "&".into(),
                        "lt" => "<".into(),
                        "gt" => ">".into(),
                        "quot" => "\"".into(),
                        "apos" => "'".into(),
                        _ => String::new(),
                    },
                };
                push_text(&mut stack, &resolved);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    // Unclosed elements (a truncated part) are attached, not lost.
    while stack.len() > 1 {
        let node = stack.pop().unwrap_or_default();
        if let Some(top) = stack.last_mut() {
            top.children.push(Child::El(node));
        }
    }
    let doc = stack.pop().unwrap_or_default();
    doc.elements()
        .next()
        .cloned()
        .ok_or_else(|| bad("no root element".into()))
}

fn element(e: &quick_xml::events::BytesStart) -> Node {
    let name = e.local_name().as_ref().to_string();
    let attrs = e
        .attributes()
        .flatten()
        .map(|a| {
            (
                a.key.local_name().as_ref().to_string(),
                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .map(|v| v.into_owned())
                    .unwrap_or_else(|_| a.value.to_string()),
            )
        })
        .collect();
    Node {
        name,
        attrs,
        children: Vec::new(),
    }
}

fn push_text(stack: &mut [Node], text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(top) = stack.last_mut() {
        match top.children.last_mut() {
            Some(Child::Text(t)) => t.push_str(text),
            _ => top.children.push(Child::Text(text.to_string())),
        }
    }
}

/// Largest XML part read (uncompressed): a guard against zip bombs.
const MAX_PART_BYTES: u64 = 256 * 1024 * 1024;

/// Office files that aren't zip packages are OLE "compound files": either an
/// encrypted (password-protected) modern file, or the pre-2007 binary format.
/// Returns the error to show, or Ok when the file is not a compound file.
///
/// `app` names the application ("Word"), `modern` the extension to save as
/// (".docx").
pub(crate) fn reject_compound_file(path: &Path, app: &str, modern: &str) -> Result<()> {
    const MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let mut head = Vec::new();
    let file = std::fs::File::open(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    file.take(1 << 20).read_to_end(&mut head).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !head.starts_with(&MAGIC) {
        return Ok(());
    }
    // An encrypted package keeps its content in a stream named
    // "EncryptedPackage" (MS-OFFCRYPTO); stream names are UTF-16LE.
    let name: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encrypted = head.windows(name.len()).any(|w| w == name.as_slice());
    let message = if encrypted {
        format!("this {app} file is password-protected; remove the password in {app} and save it again")
    } else {
        format!("this is an older {app} 97–2003 file; open it in {app} and save it as {modern}")
    };
    Err(Error::Parse {
        path: path.to_path_buf(),
        message,
    })
}

/// An Office file opened as a zip archive.
pub(crate) struct Package {
    zip: zip::ZipArchive<std::fs::File>,
    path: std::path::PathBuf,
}

impl Package {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let zip = zip::ZipArchive::new(file).map_err(|e| Error::Parse {
            path: path.to_path_buf(),
            message: format!("not a valid Office file: {e}"),
        })?;
        Ok(Self {
            zip,
            path: path.to_path_buf(),
        })
    }

    /// A part's text, or None if the package doesn't have it (or it is
    /// larger than any real part should be). UTF-16 parts (with a byte-order
    /// mark) are decoded.
    pub(crate) fn text(&mut self, name: &str) -> Option<String> {
        let name = name.trim_start_matches('/');
        let part = self.zip.by_name(name).ok()?;
        if part.size() > MAX_PART_BYTES {
            tracing::warn!(part = name, size = part.size(), "skipping an oversized part");
            return None;
        }
        let mut bytes = Vec::with_capacity(part.size() as usize);
        part.take(MAX_PART_BYTES).read_to_end(&mut bytes).ok()?;
        Some(decode(&bytes))
    }

    /// The main part (`officeDocument` relationship in `_rels/.rels`), e.g.
    /// `word/document.xml`. Works for Strict OOXML, whose relationship types
    /// use different URIs.
    pub(crate) fn main_part(&mut self) -> Option<String> {
        self.relationships("_rels/.rels", "")
            .into_iter()
            .find(|(_, kind, _)| kind.ends_with("/officeDocument"))
            .map(|(_, _, target)| target)
    }

    /// Relationships of a part (from `<dir>/_rels/<file>.rels`), with targets
    /// resolved against the part's folder.
    pub(crate) fn relationships_of(&mut self, part: &str) -> Vec<(String, String, String)> {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let rels = if dir.is_empty() {
            format!("_rels/{file}.rels")
        } else {
            format!("{dir}/_rels/{file}.rels")
        };
        self.relationships(&rels, dir)
    }

    /// A part parsed as XML, or None if missing or unreadable.
    pub(crate) fn xml(&mut self, name: &str) -> Option<Node> {
        parse(&self.text(name)?).ok()
    }

    /// The main part, required: a clear error if it's missing.
    pub(crate) fn required(&mut self, name: &str) -> Result<Node> {
        let text = self.text(name).ok_or_else(|| Error::Parse {
            path: self.path.clone(),
            message: format!("{name} is missing"),
        })?;
        parse(&text).map_err(|e| Error::Parse {
            path: self.path.clone(),
            message: e.to_string(),
        })
    }

    /// `dc:title` from docProps/core.xml, if set.
    pub(crate) fn title(&mut self) -> Option<String> {
        let core = self.xml("docProps/core.xml")?;
        let t = super::rich::squash(&text_of(core.child("title")?));
        (!t.is_empty()).then_some(t)
    }

    /// Relationship id → target path (resolved against `base_dir`) from a
    /// `.rels` part.
    pub(crate) fn relationships(&mut self, rels: &str, base_dir: &str) -> Vec<(String, String, String)> {
        let Some(root) = self.xml(rels) else { return Vec::new() };
        root.elements()
            .filter(|r| r.name == "Relationship")
            .filter_map(|r| {
                let id = r.attr("Id")?.to_string();
                let kind = r.attr("Type").unwrap_or_default().to_string();
                let target = r.attr("Target")?;
                Some((id, kind, resolve(base_dir, target)))
            })
            .collect()
    }
}

/// The target of the first relationship whose type ends with `suffix`
/// (e.g. "/styles", "/numbering").
pub(crate) fn target_by_suffix(rels: &[(String, String, String)], suffix: &str) -> Option<String> {
    rels.iter()
        .find(|(_, kind, _)| kind.ends_with(suffix))
        .map(|(_, _, t)| t.clone())
}

/// Bytes to text: UTF-16 (by byte-order mark) or UTF-8 (lossy).
fn decode(bytes: &[u8]) -> String {
    let utf16 = |b: &[u8], le: bool| -> String {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| {
                if le {
                    u16::from_le_bytes(c)
                } else {
                    u16::from_be_bytes(c)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Resolve a relationship target against the folder of the part that names it.
fn resolve(base_dir: &str, target: &str) -> String {
    if let Some(abs) = target.strip_prefix('/') {
        return abs.to_string();
    }
    let mut parts: Vec<&str> = base_dir.split('/').filter(|p| !p.is_empty()).collect();
    for seg in target.split('/') {
        match seg {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// All text under a node, in order.
pub(crate) fn text_of(node: &Node) -> String {
    let mut s = String::new();
    collect_text(node, &mut s);
    s
}

fn collect_text(node: &Node, out: &mut String) {
    for c in &node.children {
        match c {
            Child::Text(t) => out.push_str(t),
            Child::El(n) => collect_text(n, out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_attributes_text_and_entities() {
        let root = parse(r#"<?xml version="1.0"?><w:document xmlns:w="x"><w:p w:rsid="1"><w:t xml:space="preserve">Fish &amp; chips &#8211; </w:t><w:t>now</w:t></w:p><w:br/></w:document>"#).unwrap();
        assert_eq!(root.name, "document");
        let p = root.child("p").unwrap();
        assert_eq!(p.attr("rsid"), Some("1"));
        assert_eq!(text_of(p), "Fish & chips \u{2013} now");
        assert!(root.child("br").is_some());
        let mut ts = Vec::new();
        root.find_all("t", &mut ts);
        assert_eq!(ts.len(), 2);
    }

    #[test]
    fn compound_files_get_clear_messages() {
        let dir = tempfile::tempdir().unwrap();
        let magic = [0xD0u8, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        let legacy = dir.path().join("old.docx");
        std::fs::write(&legacy, [&magic[..], &[0u8; 600]].concat()).unwrap();
        let err = reject_compound_file(&legacy, "Word", ".docx").unwrap_err().to_string();
        assert!(err.contains("97–2003") && err.contains(".docx"), "{err}");

        let locked = dir.path().join("locked.docx");
        let name: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(&locked, [&magic[..], &[0u8; 100], &name[..]].concat()).unwrap();
        let err = reject_compound_file(&locked, "Word", ".docx").unwrap_err().to_string();
        assert!(err.contains("password-protected"), "{err}");

        let zip = dir.path().join("ok.docx");
        std::fs::write(&zip, b"PK\x03\x04rest").unwrap();
        assert!(reject_compound_file(&zip, "Word", ".docx").is_ok());
    }

    #[test]
    fn decodes_utf16_parts() {
        let mut b = vec![0xFF, 0xFE];
        b.extend("<a>é</a>".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode(&b), "<a>é</a>");
    }

    #[test]
    fn resolves_relationship_targets() {
        assert_eq!(resolve("ppt", "slides/slide1.xml"), "ppt/slides/slide1.xml");
        assert_eq!(resolve("ppt/slides", "../notesSlides/n1.xml"), "ppt/notesSlides/n1.xml");
        assert_eq!(resolve("word", "/word/media/a.png"), "word/media/a.png");
    }
}
