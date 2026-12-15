//! End-to-end: Word documents built in the test, indexed through the engine,
//! then searched, read and outlined.

mod common;

use std::io::Write;
use std::path::Path;

use agentshelf_core::parse::{Block, BlockSink, DocKind, ParseContext};
use agentshelf_core::read::{GrepRequest, ReadRequest, ReadTarget};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::TestEnv;

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRICT_W_NS: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const STRICT_REL_NS: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

/// A Word package to write: the body's XML, extra parts related from the
/// main part as (relationship type, name under word/, xml), and dc:title.
#[derive(Default)]
struct Docx {
    body: String,
    parts: Vec<(&'static str, String, String)>,
    core_title: Option<String>,
    strict: bool,
}

impl Docx {
    fn new(body: impl Into<String>) -> Self {
        Docx {
            body: body.into(),
            ..Docx::default()
        }
    }

    fn part(mut self, kind: &'static str, name: &str, xml: impl Into<String>) -> Self {
        self.parts.push((kind, name.to_string(), xml.into()));
        self
    }

    fn write(&self, path: &Path) {
        let (w, rel) = if self.strict {
            (STRICT_W_NS, STRICT_REL_NS)
        } else {
            (W_NS, REL_NS)
        };
        let ns = format!(
            r#"xmlns:w="{w}" xmlns:r="{rel}" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml""#
        );
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        let mut put = |name: &str, data: &str| {
            z.start_file(name, opts).unwrap();
            z.write_all(data.as_bytes()).unwrap();
        };
        put(
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        );
        let core_rel = if self.core_title.is_some() {
            r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#
        } else {
            ""
        };
        put(
            "_rels/.rels",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="word/document.xml"/>{core_rel}</Relationships>"#
            ),
        );
        if let Some(t) = &self.core_title {
            put(
                "docProps/core.xml",
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{t}</dc:title></cp:coreProperties>"#
                ),
            );
        }
        put(
            "word/document.xml",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {ns}><w:body>{}<w:sectPr/></w:body></w:document>"#,
                self.body
            ),
        );
        let rels: String = self
            .parts
            .iter()
            .enumerate()
            .map(|(i, (kind, name, _))| {
                format!(
                    r#"<Relationship Id="rId{}" Type="{rel}/{kind}" Target="{name}"/>"#,
                    i + 10
                )
            })
            .collect();
        put(
            "word/_rels/document.xml.rels",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
            ),
        );
        for (_, name, xml) in &self.parts {
            put(&format!("word/{name}"), &xml.replace("{ns}", &ns));
        }
        z.finish().unwrap();
    }
}

fn p(text: &str) -> String {
    format!(r#"<w:p><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#)
}

fn styled(style: &str, text: &str) -> String {
    format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#)
}

fn numbered(num: &str, ilvl: u8, text: &str) -> String {
    format!(
        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{ilvl}"/><w:numId w:val="{num}"/></w:numPr></w:pPr><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
    )
}

fn cell(text: &str) -> String {
    format!("<w:tc>{}</w:tc>", p(text))
}

fn row(cells: &[&str]) -> String {
    format!("<w:tr>{}</w:tr>", cells.iter().map(|c| cell(c)).collect::<String>())
}

const STYLES: &str = r#"<w:styles {ns}>
  <w:style w:type="paragraph" w:default="1" w:styleId="Standard"><w:name w:val="Normal"/></w:style>
  <w:style w:type="paragraph" w:styleId="Titel"><w:name w:val="Title"/><w:basedOn w:val="Standard"/></w:style>
  <w:style w:type="paragraph" w:styleId="berschrift1"><w:name w:val="heading 1"/><w:basedOn w:val="Standard"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:style>
  <w:style w:type="paragraph" w:styleId="berschrift2"><w:name w:val="heading 2"/><w:basedOn w:val="berschrift1"/></w:style>
  <w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="Zwischentitel"/><w:basedOn w:val="Standard"/></w:style>
  <w:style w:type="paragraph" w:styleId="ClauseHead"><w:name w:val="Clause Heading"/><w:basedOn w:val="berschrift2"/></w:style>
  <w:style w:type="paragraph" w:styleId="LoopA"><w:name w:val="Loop A"/><w:basedOn w:val="LoopB"/></w:style>
  <w:style w:type="paragraph" w:styleId="LoopB"><w:name w:val="Loop B"/><w:basedOn w:val="LoopA"/></w:style>
  <w:style w:type="paragraph" w:styleId="Verz1"><w:name w:val="toc 1"/></w:style>
</w:styles>"#;

const NUMBERING: &str = r#"<w:numbering {ns}>
  <w:abstractNum w:abstractNumId="10">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:suff w:val="tab"/></w:lvl>
    <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1.%2"/></w:lvl>
    <w:lvl w:ilvl="2"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="(%3)"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="10"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride></w:num>
</w:numbering>"#;

fn filler(topic: &str) -> String {
    format!("The supplier shall perform the {topic} with due care, skill and diligence at all times. ").repeat(15)
}

fn contract() -> Docx {
    let body = [
        styled("Titel", "Master Services Agreement"),
        styled("Verz1", "Payment terms ........ 1"),
        styled("berschrift1", "Payment terms"),
        numbered("1", 0, "Fees"),
        numbered("1", 1, &filler("services")),
        numbered("1", 1, &filler("deliverables")),
        numbered(
            "1",
            2,
            &format!(
                "Payment is due within thirty days of the invoice date. {}",
                "Invoices are issued monthly in arrears and list each service. ".repeat(8)
            ),
        ),
        numbered("1", 2, "Late payments accrue interest at two percent."),
        styled("ClauseHead", "Term and termination"),
        r#"<w:p><w:pPr><w:outlineLvl w:val="2"/></w:pPr><w:r><w:t>Notices</w:t></w:r></w:p>"#.to_string(),
        styled("Heading3", "Localized id is not a heading"),
        styled("LoopA", "Cycle body text."),
        numbered("2", 0, "Restarted clause"),
        numbered("0", 0, "Not numbered"),
    ]
    .concat();
    Docx {
        core_title: Some("Document1".into()),
        ..Docx::new(body)
    }
    .part("styles", "styles.xml", STYLES)
    .part("numbering", "numbering.xml", NUMBERING)
}

/// Index the files written by `build` into a fresh library.
fn index(build: impl FnOnce(&Path)) -> (TestEnv, i64) {
    let env = TestEnv::new();
    let files = env.files();
    build(&files);
    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &files).unwrap();
    env.engine.sync(c.id, &mut |_| {}).unwrap();
    (env, c.id)
}

fn doc(env: &TestEnv, c: i64, name: &str) -> agentshelf_core::ingest::DocumentInfo {
    env.engine
        .documents(Some(c))
        .unwrap()
        .into_iter()
        .find(|d| d.path.ends_with(name))
        .unwrap()
}

fn full_text(env: &TestEnv, id: i64) -> String {
    env.engine
        .read(&ReadRequest {
            target: ReadTarget::Bytes {
                document_id: id,
                start: 0,
                end: None,
            },
            context_bytes: 0,
            max_bytes: 10_000_000,
        })
        .unwrap()
        .text
}

fn read_ref(env: &TestEnv, reference: &str) -> String {
    env.engine
        .read(&ReadRequest {
            target: ReadTarget::Ref {
                reference: reference.to_string(),
            },
            context_bytes: 0,
            max_bytes: 100_000,
        })
        .unwrap()
        .text
}

fn search(env: &TestEnv, query: &str) -> agentshelf_core::search::SearchResponse {
    env.engine
        .search(&SearchRequest {
            query: query.into(),
            collection_id: None,
            document_id: None,
            mode: SearchMode::Words,
            limit: 10,
        })
        .unwrap()
}

fn count(env: &TestEnv, pattern: &str) -> usize {
    env.engine
        .grep(&GrepRequest {
            pattern: pattern.into(),
            literal: true,
            ignore_case: false,
            collection_id: None,
            document_id: None,
            context_lines: 0,
            max_matches: 1000,
        })
        .unwrap()
        .matches
        .len()
}

#[test]
fn headings_title_numbering_and_exact_passages() {
    let (env, c) = index(|dir| contract().write(&dir.join("contract.docx")));
    let d = doc(&env, c, "contract.docx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    assert_eq!(d.title.as_deref(), Some("Master Services Agreement"));
    assert_eq!(d.page_count, None);
    assert_eq!(d.notice, None);

    let outline = env.engine.outline(d.id).unwrap();
    let titles: Vec<_> = outline.sections.iter().map(|s| (s.level, s.title.as_str())).collect();
    assert_eq!(
        titles,
        [(1, "Payment terms"), (2, "Term and termination"), (3, "Notices")]
    );

    let text = full_text(&env, d.id);
    assert!(
        text.starts_with("Master Services Agreement\n\nPayment terms\n\n1. Fees\n\n1.1 The supplier"),
        "{text:.200}"
    );
    assert!(!text.contains("........"), "TOC entries are skipped");
    assert!(text.contains("\n\n(a) Payment is due within thirty days"));
    assert!(text.contains("\n\n(b) Late payments accrue interest"));
    assert!(
        text.contains(
            "\n\nLocalized id is not a heading\n\nCycle body text.\n\n5. Restarted clause\n\nNot numbered\n\n"
        )
    );

    // The clause path is searchable, and the hit reads back exactly.
    let hits = search(&env, "thirty days invoice date");
    let top = &hits.hits[0];
    assert!(top.section.ends_with("Payment terms › 1.2(a)"), "{}", top.section);
    let passage = read_ref(&env, &top.reference);
    assert_eq!(passage, text[top.byte_start as usize..top.byte_end as usize]);
    assert!(passage.starts_with("(a) Payment is due"));
    assert!(!search(&env, "1.2(a)").hits.is_empty());
}

#[derive(Default)]
struct Collect(Vec<Block>);

impl BlockSink for Collect {
    fn start(&mut self, _title: Option<&str>) -> agentshelf_core::Result<()> {
        Ok(())
    }
    fn block(&mut self, block: Block) -> agentshelf_core::Result<()> {
        self.0.push(block);
        Ok(())
    }
}

#[test]
fn blocks_concatenate_to_the_stored_text() {
    let (env, c) = index(|dir| contract().write(&dir.join("contract.docx")));
    let d = doc(&env, c, "contract.docx");
    let mut sink = Collect::default();
    agentshelf_core::parse::parse(DocKind::Word, Path::new(&d.path), &ParseContext::default(), &mut sink).unwrap();
    let joined: String = sink.0.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(joined, full_text(&env, d.id));
    let labels: Vec<_> = sink.0.iter().filter_map(|b| b.label.as_deref()).collect();
    assert_eq!(labels, ["1", "1.1", "1.2", "1.2(a)", "1.2(b)", "5"]);
}

#[test]
fn titles_from_core_properties_unless_junk() {
    let (env, c) = index(|dir| {
        Docx {
            core_title: Some("Microsoft Word - draft.doc".into()),
            ..Docx::new(p("Some text."))
        }
        .write(&dir.join("junk.docx"));
        Docx {
            core_title: Some("Lease Agreement 2026".into()),
            ..Docx::new(p("Some text."))
        }
        .write(&dir.join("lease.docx"));
    });
    assert_eq!(doc(&env, c, "junk.docx").title.as_deref(), Some("junk"));
    assert_eq!(
        doc(&env, c, "lease.docx").title.as_deref(),
        Some("Lease Agreement 2026")
    );
}

const FOOTNOTES: &str = r#"<w:footnotes {ns}>
  <w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
  <w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>
  <w:footnote w:id="1"><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> As amended by the Finance Act 2020.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;

const ENDNOTES: &str = r#"<w:endnotes {ns}>
  <w:endnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:endnote>
  <w:endnote w:id="1"><w:p><w:r><w:endnoteRef/></w:r><w:r><w:t xml:space="preserve"> Rates are reviewed yearly.</w:t></w:r></w:p></w:endnote>
</w:endnotes>"#;

const COMMENTS: &str = r#"<w:comments {ns}>
  <w:comment w:id="0" w:author="Jane Doe" w:initials="JD"><w:p><w:r><w:t>Confirm with finance.</w:t></w:r></w:p></w:comment>
</w:comments>"#;

#[test]
fn tracked_changes_fields_notes_and_comments() {
    let body = [
        // A TOC field spans paragraphs; its result is skipped.
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-3" \h </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Fees ........ 2</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>Scope ........ 3</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        r#"<w:p><w:r><w:t xml:space="preserve">Invoices are payable within </w:t></w:r><w:commentRangeStart w:id="0"/><w:del w:id="5" w:author="Bob"><w:r><w:delText>sixty</w:delText></w:r></w:del><w:ins w:id="6" w:author="Bob"><w:r><w:t>thirty days</w:t></w:r></w:ins><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r><w:r><w:t xml:space="preserve"> under the tax rules</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:t xml:space="preserve">, see clause </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> REF _Ref123 \r \h </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>4.2</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t>.</w:t></w:r><w:r><w:endnoteReference w:id="1"/></w:r></w:p>"#,
        "<w:tbl><w:tblPr><w:tblLook w:val=\"04A0\"/></w:tblPr>",
        &row(&["Rate", "Value"]),
        r#"<w:tr><w:trPr><w:del w:id="7" w:author="Bob"/></w:trPr><w:tc><w:p><w:r><w:delText>Obsolete rate</w:delText></w:r></w:p></w:tc><w:tc><w:p><w:r><w:delText>9%</w:delText></w:r></w:p></w:tc></w:tr>"#,
        &row(&["Standard", "20%"]),
        "</w:tbl>",
        &p("Closing paragraph."),
    ]
    .concat();
    let docx = Docx::new(body)
        .part("footnotes", "footnotes.xml", FOOTNOTES)
        .part("endnotes", "endnotes.xml", ENDNOTES)
        .part("comments", "comments.xml", COMMENTS);
    let (env, c) = index(|dir| docx.write(&dir.join("terms.docx")));
    let d = doc(&env, c, "terms.docx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    assert_eq!(
        d.notice.as_deref(),
        Some("Has tracked changes: the accepted text is indexed.")
    );

    let text = full_text(&env, d.id);
    assert_eq!(
        text,
        "Invoices are payable within thirty days under the tax rules[1], see clause 4.2.\n\n\
         [1] As amended by the Finance Act 2020.\n\n\
         Rate | Value\nStandard | 20%\n\n\
         Closing paragraph.\n\n\
         Endnotes\n\n[1] Rates are reviewed yearly.\n\n\
         Comments\n\nComment (Jane Doe) on \"thirty days\": Confirm with finance.\n\n"
    );
    assert!(search(&env, "sixty").hits.is_empty());
    assert!(search(&env, "obsolete").hits.is_empty());
    let outline = env.engine.outline(d.id).unwrap();
    let titles: Vec<_> = outline.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["Endnotes", "Comments"]);
}

#[test]
fn text_boxes_images_placeholders_headers_and_footers() {
    let txbx = |t: &str| format!("<w:txbxContent>{}</w:txbxContent>", p(t));
    let body = [
        format!(
            r#"<w:p><w:r><w:t>Anchor paragraph.</w:t></w:r><w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><wp:anchor><wp:docPr id="1" name="Text Box 1"/><a:graphic><a:graphicData><wps:wsp><wps:txbx>{}</wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></mc:Choice><mc:Fallback><w:pict><v:shape><v:textbox>{}</v:textbox></v:shape></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>"#,
            txbx("Sidebar: key dates"),
            txbx("Sidebar: key dates")
        ),
        r#"<w:p><w:r><w:t>Our logo</w:t></w:r><w:r><w:drawing><wp:inline><wp:docPr id="2" name="Picture 2" descr="Acme rocket logo"/></wp:inline></w:drawing></w:r></w:p>"#.into(),
        format!(
            r#"<w:sdt><w:sdtPr><w:alias w:val="Client"/><w:showingPlcHdr/></w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt>"#,
            p("Click or tap here to enter text.")
        ),
        format!(r#"<w:sdt><w:sdtPr><w:alias w:val="Client"/></w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt>"#, p("Client: Initech")),
    ]
    .concat();
    let header = |t: &str| format!(r#"<w:hdr {{ns}}>{}</w:hdr>"#, p(t));
    let page_footer = r#"<w:ftr {ns}><w:p><w:r><w:t xml:space="preserve">Page </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>PAGE</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>7</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p><w:p><w:fldSimple w:instr=" PAGE "><w:r><w:t>7</w:t></w:r></w:fldSimple></w:p><w:p><w:r><w:t>Draft v2</w:t></w:r></w:p></w:ftr>"#;
    let docx = Docx::new(body)
        .part("header", "header1.xml", header("Acme Corp Confidential"))
        .part("header", "header2.xml", header("Acme Corp Confidential"))
        .part("footer", "footer1.xml", page_footer);
    let (env, c) = index(|dir| docx.write(&dir.join("memo.docx")));
    let d = doc(&env, c, "memo.docx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    assert_eq!(
        full_text(&env, d.id),
        "Anchor paragraph.\n\nSidebar: key dates\n\nOur logo [Image: Acme rocket logo]\n\nClient: Initech\n\n\
         Headers and footers\n\nAcme Corp Confidential\nDraft v2\n\n"
    );
    assert_eq!(count(&env, "Sidebar"), 1);
    let text = full_text(&env, d.id);
    let hit = &search(&env, "rocket logo").hits[0];
    let passage = read_ref(&env, &hit.reference);
    assert_eq!(passage, text[hit.byte_start as usize..hit.byte_end as usize]);
    assert!(passage.contains("Our logo [Image: Acme rocket logo]\n\n"));
}

#[test]
fn tables_with_spans_merges_headers_and_nesting() {
    let merged = [
        "<w:tbl><w:tblPr><w:tblLook w:firstRow=\"0\" w:val=\"04A0\"/></w:tblPr>",
        r#"<w:tr><w:trPr><w:tblHeader/></w:trPr>"#,
        &cell("Region"),
        &cell("Product"),
        &cell("Units"),
        "</w:tr>",
        r#"<w:tr><w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>North</w:t></w:r></w:p></w:tc>"#,
        &cell("Widgets"),
        &cell("120"),
        "</w:tr>",
        r#"<w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>"#,
        &cell("Gadgets"),
        &cell("75"),
        "</w:tr>",
        r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>Total</w:t></w:r></w:p></w:tc>"#,
        &cell("195"),
        "</w:tr>",
        "<w:tr>",
        &cell("South"),
        "<w:tc><w:tbl>",
        &row(&["Kits", "Red"]),
        &row(&["Packs", "Blue"]),
        "</w:tbl><w:p/></w:tc>",
        &cell("40"),
        "</w:tr></w:tbl>",
    ]
    .concat();
    let single = ["<w:tbl>", &row(&["Boxed warning: handle with care."]), "</w:tbl>"].concat();
    let big: String = [
        "<w:tbl><w:tblPr><w:tblLook w:firstRow=\"1\"/></w:tblPr>".to_string(),
        row(&["Name", "Value"]),
        (0..400)
            .map(|i| row(&[&format!("item{i}"), &format!("value number {i}")]))
            .collect(),
        "</w:tbl>".to_string(),
    ]
    .concat();
    let docx = Docx::new([merged, single, big].concat());
    let (env, c) = index(|dir| docx.write(&dir.join("sales.docx")));
    let d = doc(&env, c, "sales.docx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    let text = full_text(&env, d.id);
    assert!(
        text.starts_with(
            "Region | Product | Units\nNorth | Widgets | 120\nNorth | Gadgets | 75\nTotal | 195\n\
             South | Kits, Red; Packs, Blue | 40\n\nBoxed warning: handle with care.\n\nName | Value\nitem0 | value number 0\n"
        ),
        "{text:.400}"
    );
    // Every row group of the long table repeats its header.
    let groups = text.matches("Name | Value\n").count();
    assert!(groups > 3, "{groups}");
    assert_eq!(text.matches("\n\nName | Value\n").count(), groups);
    let hit = &search(&env, "item399").hits[0];
    let passage = read_ref(&env, &hit.reference);
    assert!(passage.starts_with("Name | Value\n") && passage.contains("item399 | value number 399"));
}

#[test]
fn strict_documents_are_read() {
    let styles =
        r#"<w:styles {ns}><w:style w:type="paragraph" w:styleId="H1"><w:name w:val="heading 1"/></w:style></w:styles>"#;
    let docx = Docx {
        strict: true,
        ..Docx::new([styled("H1", "Strict heading"), p("Strict body text.")].concat())
    }
    .part("styles", "styles.xml", styles);
    let (env, c) = index(|dir| docx.write(&dir.join("strict.docx")));
    let d = doc(&env, c, "strict.docx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    assert_eq!(full_text(&env, d.id), "Strict heading\n\nStrict body text.\n\n");
    assert_eq!(env.engine.outline(d.id).unwrap().sections[0].title, "Strict heading");
}

#[test]
fn unreadable_files_get_clear_errors() {
    let magic = [0xD0u8, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let (env, c) = index(|dir| {
        std::fs::write(dir.join("legacy.docx"), [&magic[..], &[0u8; 600]].concat()).unwrap();
        let name: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(dir.join("locked.docx"), [&magic[..], &[0u8; 100], &name[..]].concat()).unwrap();
        std::fs::write(dir.join("plain.docx"), "just some text, not a zip").unwrap();
    });
    let error = |name: &str| {
        let d = doc(&env, c, name);
        assert_eq!(d.status, "error");
        d.error.unwrap()
    };
    assert!(error("legacy.docx").contains("97–2003"));
    assert!(error("locked.docx").contains("password-protected"));
    assert!(error("plain.docx").contains("not a valid Office file"));
}

/// A paragraph as `textutil -convert docx` writes it: direct run formatting,
/// no styles or numbering parts.
fn formatted(text: &str, sz: u32, bold: bool, centered: bool) -> String {
    let b = if bold { "<w:b/>" } else { "" };
    let jc = if centered {
        r#"<w:pPr><w:jc w:val="center"/></w:pPr>"#
    } else {
        ""
    };
    format!(
        r#"<w:p>{jc}<w:r><w:rPr><w:rFonts w:ascii="Times New Roman"/>{b}<w:sz w:val="{sz}"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
    )
}

#[test]
fn headings_from_direct_formatting_without_styles() {
    let body_para = |topic: &str| {
        formatted(
            &format!("This clause covers {topic} and applies to both parties for the whole term of the agreement."),
            24,
            false,
            false,
        )
    };
    let body = [
        formatted("Services Agreement", 48, true, false),
        formatted("1. Definitions", 36, true, false),
        body_para("defined terms"),
        body_para("interpretation"),
        formatted("2. Payment", 36, true, false),
        body_para("invoices"),
        // A bold, centered, body-size label, like a table header row.
        formatted("Rate", 24, true, true),
        body_para("payment dates"),
        formatted("3. Fees", 36, true, false),
        format!(
            "<w:tbl><w:tr><w:tc>{}</w:tc></w:tr><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>",
            formatted("Hourly", 24, true, true),
            formatted("Fees are charged per hour of work", 24, false, false)
        ),
        body_para("expenses"),
        formatted("4. Termination", 36, true, false),
        body_para("notice"),
        body_para("survival"),
    ]
    .concat();
    let (env, c) = index(|dir| Docx::new(body).write(&dir.join("textutil.docx")));
    let d = doc(&env, c, "textutil.docx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    assert_eq!(d.title.as_deref(), Some("Services Agreement"));
    let outline = env.engine.outline(d.id).unwrap();
    let titles: Vec<_> = outline.sections.iter().map(|s| (s.level, s.title.as_str())).collect();
    assert_eq!(
        titles,
        [
            (1, "1. Definitions"),
            (1, "2. Payment"),
            (1, "3. Fees"),
            (1, "4. Termination")
        ]
    );
    let text = full_text(&env, d.id);
    assert!(
        text.starts_with("Services Agreement\n\n1. Definitions\n\n"),
        "{text:.80}"
    );
    assert!(text.contains("\n\nRate\n\n") && text.contains("\n\nHourly\n\n"));
}
