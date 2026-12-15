use std::io::Write;

use super::*;
use crate::parse::Block;

#[derive(Default)]
struct Sink {
    title: Option<String>,
    blocks: Vec<Block>,
    notices: Vec<String>,
}

impl BlockSink for Sink {
    fn start(&mut self, title: Option<&str>) -> Result<()> {
        self.title = title.map(str::to_string);
        Ok(())
    }
    fn block(&mut self, block: Block) -> Result<()> {
        self.blocks.push(block);
        Ok(())
    }
    fn notice(&mut self, message: &str) {
        self.notices.push(message.to_string());
    }
}

impl Sink {
    fn texts(&self) -> Vec<&str> {
        self.blocks.iter().map(|b| b.text.trim_end()).collect()
    }
}

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:v="urn:schemas-microsoft-com:vml""#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A .docx with `body` and extra parts: (relationship type, part name, xml).
fn docx(body: &str, parts: &[(&str, &str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.docx");
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    let mut put = |name: &str, data: &str| {
        z.start_file(name, opts).unwrap();
        z.write_all(data.as_bytes()).unwrap();
    };
    put(
        "[Content_Types].xml",
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#,
    );
    put(
        "_rels/.rels",
        &format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
        ),
    );
    put(
        "word/document.xml",
        &format!(r#"<?xml version="1.0"?><w:document {W}><w:body>{body}</w:body></w:document>"#),
    );
    let rels: String = parts
        .iter()
        .enumerate()
        .map(|(i, (kind, name, _))| {
            format!(
                r#"<Relationship Id="rId{}" Type="{REL}/{kind}" Target="{name}"/>"#,
                i + 10
            )
        })
        .collect();
    put(
        "word/_rels/document.xml.rels",
        &format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
        ),
    );
    for (_, name, xml) in parts {
        put(&format!("word/{name}"), xml);
    }
    z.finish().unwrap();
    (dir, path)
}

fn run(body: &str, parts: &[(&str, &str, &str)]) -> Sink {
    let (_dir, path) = docx(body, parts);
    let mut sink = Sink::default();
    parse(&path, &mut sink).unwrap();
    sink
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r></w:p>")
}

#[test]
fn run_text_rules_and_entities() {
    let body = r#"<w:p><w:r><w:t>Fish &amp; chips</w:t><w:tab/><w:t>cost</w:t><w:br/><w:t>e</w:t><w:noBreakHyphen/><w:t>mail co</w:t><w:softHyphen/><w:t>operate &#8211; ok</w:t><w:delText>gone</w:delText></w:r></w:p>"#;
    let s = run(body, &[]);
    assert_eq!(s.texts(), ["Fish & chips cost\ne-mail cooperate \u{2013} ok"]);
}

#[test]
fn fields_keep_results_and_skip_tables_of_contents() {
    let body = r#"
      <w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> TOC \o "1-3" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Intro .... 1</w:t></w:r></w:p>
      <w:p><w:r><w:t>Scope .... 2</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
      <w:p><w:r><w:t xml:space="preserve">See clause </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> REF _Ref1 \r </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>4.2</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t xml:space="preserve"> and </w:t></w:r><w:fldSimple w:instr=" DATE "><w:r><w:t>today</w:t></w:r></w:fldSimple></w:p>
      <w:p><w:fldSimple w:instr=" INDEX "><w:r><w:t>apple, 3</w:t></w:r></w:fldSimple></w:p>"#;
    let s = run(body, &[]);
    assert_eq!(s.texts(), ["See clause 4.2 and today"]);
}

#[test]
fn tracked_changes_are_accepted_with_a_notice() {
    let body = r#"
      <w:p><w:r><w:t xml:space="preserve">Pay within </w:t></w:r><w:del w:id="1"><w:r><w:delText>sixty</w:delText></w:r></w:del><w:ins w:id="2"><w:r><w:t>thirty</w:t></w:r></w:ins><w:r><w:t xml:space="preserve"> days.</w:t></w:r><w:moveFrom><w:r><w:t>Moved away</w:t></w:r></w:moveFrom></w:p>
      <w:p><w:pPr><w:rPr><w:del w:id="3"/></w:rPr></w:pPr><w:r><w:t xml:space="preserve">Joined </w:t></w:r></w:p>
      <w:p><w:r><w:t>paragraph.</w:t></w:r></w:p>
      <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Item</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Price</w:t></w:r></w:p></w:tc></w:tr>
        <w:tr><w:trPr><w:del w:id="4"/></w:trPr><w:tc><w:p><w:r><w:t>Removed row</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc></w:tr>
        <w:tr><w:tc><w:p><w:r><w:t>Apples</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>3</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
    let s = run(body, &[]);
    assert_eq!(
        s.texts(),
        [
            "Pay within thirty days.",
            "Joined paragraph.",
            "Item | Price\nApples | 3"
        ]
    );
    assert_eq!(s.notices, [TRACKED_NOTICE]);
    assert!(run(&p("clean"), &[]).notices.is_empty());
}

#[test]
fn heading_fallback_for_bold_numbered_clauses() {
    let numbering = r#"<w:numbering xmlns:w="w"><w:abstractNum w:abstractNumId="0">
        <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
        <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1.%2"/></w:lvl>
      </w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#;
    let clause = |ilvl: u8, bold: bool, text: &str| {
        let b = if bold { "<w:rPr><w:b/></w:rPr>" } else { "" };
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{ilvl}"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r>{b}<w:t>{text}</w:t></w:r></w:p>"#
        )
    };
    let body = [
        clause(0, true, "Definitions"),
        clause(1, false, "Words have meanings."),
        clause(0, true, "This bold clause ends with a period."),
        clause(0, false, "Payment"),
    ]
    .concat();
    let parts = [("numbering", "numbering.xml", numbering)];
    let s = run(&body, &parts);
    assert_eq!(
        s.texts(),
        [
            "1. Definitions",
            "1.1 Words have meanings.",
            "2. This bold clause ends with a period.",
            "3. Payment"
        ]
    );
    assert_eq!(s.blocks[0].sections[0].title, "1. Definitions");
    assert!(s.blocks[2].sections.is_empty() && s.blocks[3].sections.is_empty());
    assert_eq!(s.blocks[1].kind, BlockKind::List);
    assert_eq!(s.blocks[1].label.as_deref(), Some("1.1"));

    // With one real heading, the fallback is off.
    let styles = r#"<w:styles xmlns:w="w"><w:style w:type="paragraph" w:styleId="H"><w:name w:val="Heading 2"/></w:style></w:styles>"#;
    let body = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="H"/></w:pPr><w:r><w:t>Real</w:t></w:r></w:p>{}"#,
        clause(0, true, "Definitions")
    );
    let s = run(&body, &[parts[0], ("styles", "styles.xml", styles)]);
    assert_eq!(s.blocks[0].sections[0].level, 2);
    assert!(s.blocks[1].sections.is_empty());
}

#[test]
fn alternate_content_text_boxes_images_and_placeholders() {
    let txbx = |t: &str| format!("<w:txbxContent>{}</w:txbxContent>", p(t));
    let body = format!(
        r#"<w:p><w:r><w:t>Anchor</w:t></w:r><w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><wp:anchor><wp:docPr id="1" name="Box"/><a:graphic xmlns:a="a"><a:graphicData><wps:wsp><wps:txbx>{}</wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></mc:Choice><mc:Fallback><w:pict><v:shape><v:textbox>{}</v:textbox></v:shape></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>
        <w:p><w:r><w:t>Logo:</w:t></w:r><w:r><w:drawing><wp:inline><wp:docPr id="2" name="Picture 2" descr="Company logo"/></wp:inline></w:drawing></w:r><w:r><w:drawing><wp:inline><wp:docPr id="3" name="Picture 3" descr=""/></wp:inline></w:drawing></w:r></w:p>
        <w:sdt><w:sdtPr><w:showingPlcHdr/></w:sdtPr><w:sdtContent>{}</w:sdtContent></w:sdt>
        <w:p><w:sdt><w:sdtPr/><w:sdtContent><w:r><w:t>Filled in</w:t></w:r></w:sdtContent></w:sdt></w:p>
        <w:p><mc:AlternateContent><mc:Choice Requires="x"><w:r><w:t></w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>Fallback text</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>"#,
        txbx("Boxed note"),
        txbx("Boxed note"),
        p("Click here to enter text.")
    );
    let s = run(&body, &[]);
    assert_eq!(
        s.texts(),
        [
            "Anchor",
            "Boxed note",
            "Logo: [Image: Company logo]",
            "Filled in",
            "Fallback text"
        ]
    );
}

#[test]
fn footnotes_follow_their_paragraph() {
    let notes = format!(
        r#"<w:footnotes {W}><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:id="7"><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> As amended in 2020.</w:t></w:r></w:p></w:footnote></w:footnotes>"#
    );
    let body = format!(
        r#"<w:p><w:r><w:t>The Act</w:t></w:r><w:r><w:footnoteReference w:id="7"/></w:r><w:r><w:t xml:space="preserve"> applies.</w:t></w:r></w:p>{}"#,
        p("Next.")
    );
    let s = run(&body, &[("footnotes", "footnotes.xml", &notes)]);
    assert_eq!(s.texts(), ["The Act[1] applies.", "[1] As amended in 2020.", "Next."]);
}

#[test]
fn title_from_style_or_core_properties() {
    let styles = r#"<w:styles xmlns:w="w"><w:style w:type="paragraph" w:styleId="Titel"><w:name w:val="Title"/></w:style></w:styles>"#;
    let body = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="Titel"/></w:pPr><w:r><w:t>Lease  Agreement</w:t></w:r></w:p>{}"#,
        p("Body.")
    );
    let s = run(&body, &[("styles", "styles.xml", styles)]);
    assert_eq!(s.title.as_deref(), Some("Lease Agreement"));
    assert_eq!(s.texts(), ["Lease  Agreement", "Body."]);
    assert!(s.blocks[0].sections.is_empty());
    assert!(junk_title("Document1", "x") && junk_title("Microsoft Word - a.doc", "x") && junk_title("Test", "test"));
    assert!(!junk_title("Master Services Agreement", "msa"));
}

/// A paragraph the way `textutil -convert docx` writes one: direct run
/// formatting only (no styles part).
fn fmt_p(text: &str, sz: u32, bold: bool, centered: bool) -> String {
    let b = if bold { "<w:b/>" } else { "" };
    let jc = if centered {
        r#"<w:pPr><w:jc w:val="center"/></w:pPr>"#
    } else {
        ""
    };
    format!(r#"<w:p>{jc}<w:r><w:rPr>{b}<w:sz w:val="{sz}"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#)
}

fn body_text(topic: &str) -> String {
    fmt_p(
        &format!("The parties agree to the {topic} terms set out in this part of the agreement."),
        24,
        false,
        false,
    )
}

#[test]
fn headings_from_direct_formatting_rank_by_size() {
    let body = [
        fmt_p("Services Agreement", 48, true, false),
        fmt_p("1. Definitions", 36, true, false),
        body_text("definition"),
        fmt_p("1.1 Meaning of words", 24, true, false),
        body_text("meaning"),
        fmt_p("2. Payment", 36, true, false),
        fmt_p("Amount", 24, true, true),
        body_text("payment"),
        format!(
            "<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>",
            fmt_p("Total due", 36, true, true)
        ),
        body_text("closing"),
    ]
    .concat();
    let s = run(&body, &[]);
    assert_eq!(s.title.as_deref(), Some("Services Agreement"));
    let sections: Vec<(u8, &str)> = s
        .blocks
        .iter()
        .flat_map(|b| &b.sections)
        .map(|h| (h.level, h.title.as_str()))
        .collect();
    assert_eq!(
        sections,
        [(1, "1. Definitions"), (2, "1.1 Meaning of words"), (1, "2. Payment")]
    );
    assert_eq!(s.texts()[0], "Services Agreement");
}

#[test]
fn large_text_everywhere_is_not_headings() {
    let body = [
        fmt_p("Big one", 32, false, false),
        fmt_p("Big two", 32, false, false),
        fmt_p("Big three", 32, false, false),
        fmt_p("4.1 Notice period", 24, true, false),
        body_text("notice"),
        body_text("other"),
    ]
    .concat();
    let s = run(&body, &[]);
    let sections: Vec<(u8, &str)> = s
        .blocks
        .iter()
        .flat_map(|b| &b.sections)
        .map(|h| (h.level, h.title.as_str()))
        .collect();
    assert_eq!(sections, [(1, "4.1 Notice period")]);
    assert_eq!(s.title, None);
    assert!(section_number("Article IV Remedies") && section_number("2.3 Scope") && section_number("4) Fees"));
    assert!(!section_number("2024 results") && !section_number("Definitions"));
}
