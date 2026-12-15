//! End-to-end: PowerPoint decks built in the test, indexed through the
//! engine, then searched, read by slide and outlined.

mod common;

use std::io::Write;
use std::path::Path;

use agentshelf_core::parse::{Block, BlockSink, DocKind, ParseContext};
use agentshelf_core::read::{ReadRequest, ReadTarget};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::TestEnv;

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main" xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram""#;

/// One slide: its part number (`slideN.xml`), shapes, and related parts as
/// (relationship id, type, target under ppt/, xml).
#[derive(Default)]
struct SlideSpec {
    file: u32,
    shapes: String,
    hidden: bool,
    notes: Option<String>,
    parts: Vec<(&'static str, &'static str, &'static str, String)>,
    /// Write the slide part (false: listed but missing).
    present: bool,
}

fn slide(file: u32, shapes: impl Into<String>) -> SlideSpec {
    SlideSpec {
        file,
        shapes: shapes.into(),
        present: true,
        ..SlideSpec::default()
    }
}

/// A deck to write: slides in presentation order, p14 sections as (name,
/// slide positions), dc:title.
#[derive(Default)]
struct Pptx {
    slides: Vec<SlideSpec>,
    sections: Vec<(&'static str, Vec<usize>)>,
    core_title: Option<&'static str>,
}

impl Pptx {
    fn write(&self, path: &Path) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        let mut put = |name: &str, data: &str| {
            z.start_file(name, opts).unwrap();
            z.write_all(data.replace("{ns}", NS).as_bytes()).unwrap();
        };
        put(
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/></Types>"#,
        );
        put(
            "_rels/.rels",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="ppt/presentation.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#
            ),
        );
        if let Some(t) = self.core_title {
            put(
                "docProps/core.xml",
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{t}</dc:title></cp:coreProperties>"#
                ),
            );
        }
        let ids: String = (0..self.slides.len())
            .map(|i| format!(r#"<p:sldId id="{}" r:id="rId{}"/>"#, 256 + i, 100 + i))
            .collect();
        let sections = if self.sections.is_empty() {
            String::new()
        } else {
            let list: String = self
                .sections
                .iter()
                .map(|(name, slides)| {
                    let ids: String = slides.iter().map(|i| format!(r#"<p14:sldId id="{}"/>"#, 256 + i)).collect();
                    format!(r#"<p14:section name="{name}" id="{{00000000-0000-0000-0000-000000000000}}"><p14:sldIdLst>{ids}</p14:sldIdLst></p14:section>"#)
                })
                .collect();
            format!(
                r#"<p:extLst><p:ext uri="{{521415D9-36F7-43E2-AB2F-B90AF26B5E84}}"><p14:sectionLst>{list}</p14:sectionLst></p:ext></p:extLst>"#
            )
        };
        put(
            "ppt/presentation.xml",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation {{ns}}><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/>{sections}</p:presentation>"#
            ),
        );
        let rels: String = self
            .slides
            .iter()
            .enumerate()
            .map(|(i, s)| {
                format!(
                    r#"<Relationship Id="rId{}" Type="{REL}/slide" Target="slides/slide{}.xml"/>"#,
                    100 + i,
                    s.file
                )
            })
            .collect();
        put(
            "ppt/_rels/presentation.xml.rels",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/slideMaster" Target="slideMasters/slideMaster1.xml"/>{rels}</Relationships>"#
            ),
        );
        put("ppt/slideMasters/slideMaster1.xml", MASTER);
        put("ppt/slideLayouts/slideLayout1.xml", LAYOUT);
        put(
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#
            ),
        );
        for s in &self.slides {
            if !s.present {
                continue;
            }
            let show = if s.hidden { r#" show="0""# } else { "" };
            put(
                &format!("ppt/slides/slide{}.xml", s.file),
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld {{ns}}{show}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{}</p:spTree></p:cSld></p:sld>"#,
                    s.shapes
                ),
            );
            let mut rels = format!(
                r#"<Relationship Id="rId1" Type="{REL}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>"#
            );
            if let Some(notes) = &s.notes {
                rels.push_str(&format!(
                    r#"<Relationship Id="rId2" Type="{REL}/notesSlide" Target="../notesSlides/notesSlide{}.xml"/>"#,
                    s.file
                ));
                put(&format!("ppt/notesSlides/notesSlide{}.xml", s.file), &notes_part(notes));
            }
            for (id, kind, target, xml) in &s.parts {
                rels.push_str(&format!(
                    r#"<Relationship Id="{id}" Type="{kind}" Target="../{target}"/>"#
                ));
                put(&format!("ppt/{target}"), xml);
            }
            put(
                &format!("ppt/slides/_rels/slide{}.xml.rels", s.file),
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
                ),
            );
        }
        z.finish().unwrap();
    }
}

/// Master: positions and boilerplate text that must never be indexed.
const MASTER: &str = r#"<p:sldMaster {ns}><p:cSld><p:spTree><p:nvGrpSpPr/><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>Click to edit Master title style</a:t></a:r></a:p></p:txBody></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="1600200"/><a:ext cx="8229600" cy="4525963"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>Master text styles</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:sldMaster>"#;

/// Layout: the body placeholder sits at y = 2,000,000 EMU; the title has no
/// position of its own (it comes from the master).
const LAYOUT: &str = r#"<p:sldLayout {ns}><p:cSld><p:spTree><p:nvGrpSpPr/><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:p><a:r><a:t>Layout title prompt</a:t></a:r></a:p></p:txBody></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="3" name="Content"/><p:cNvSpPr/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="2000000"/><a:ext cx="8229600" cy="1000000"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>Layout body prompt</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:sldLayout>"#;

fn notes_part(text: &str) -> String {
    format!(
        r#"<p:notes {{ns}}><p:cSld><p:spTree><p:nvGrpSpPr/><p:grpSpPr/>
<p:sp><p:nvSpPr><p:cNvPr id="2" name="Slide Image"/><p:cNvSpPr/><p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="3" name="Notes"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>
<p:sp><p:nvSpPr><p:cNvPr id="4" name="Number"/><p:cNvSpPr/><p:nvPr><p:ph type="sldNum" idx="5"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:p><a:fld type="slidenum"><a:t>4711</a:t></a:fld></a:p></p:txBody></p:sp>
</p:spTree></p:cSld></p:notes>"#
    )
}

/// A placeholder shape without a position of its own.
fn ph(kind: &str, idx: Option<u32>, paras: &[(u8, &str)]) -> String {
    let idx = idx.map_or(String::new(), |i| format!(r#" idx="{i}""#));
    let kind = if kind.is_empty() {
        String::new()
    } else {
        format!(r#" type="{kind}""#)
    };
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="5" name="Placeholder"/><p:cNvSpPr/><p:nvPr><p:ph{kind}{idx}/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/>{}</p:txBody></p:sp>"#,
        paras_xml(paras)
    )
}

fn paras_xml(paras: &[(u8, &str)]) -> String {
    paras
        .iter()
        .map(|(lvl, t)| format!(r#"<a:p><a:pPr lvl="{lvl}"/><a:r><a:rPr lang="en-US"/><a:t>{t}</a:t></a:r></a:p>"#))
        .collect()
}

fn text_box(x: i64, y: i64, text: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="7" name="TextBox"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="1000000" cy="300000"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#
    )
}

fn picture(descr: &str) -> String {
    format!(
        r#"<p:pic><p:nvPicPr><p:cNvPr id="8" name="Picture" descr="{descr}"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill/><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="100" cy="100"/></a:xfrm></p:spPr></p:pic>"#
    )
}

fn frame(y: i64, data: &str) -> String {
    format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="9" name="Frame"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="{y}"/><a:ext cx="100" cy="100"/></p:xfrm><a:graphic><a:graphicData uri="x">{data}</a:graphicData></a:graphic></p:graphicFrame>"#
    )
}

fn cell(text: &str, attrs: &str) -> String {
    format!(r#"<a:tc{attrs}><a:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>"#)
}

fn chart_part() -> String {
    let series = |name: &str, vals: [&str; 3], fmt: &str| {
        let cats: String = ["Jan", "Feb", "Mar"]
            .iter()
            .enumerate()
            .map(|(i, c)| format!(r#"<c:pt idx="{i}"><c:v>{c}</c:v></c:pt>"#))
            .collect();
        let vals: String = vals
            .iter()
            .enumerate()
            .map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#))
            .collect();
        format!(
            r#"<c:ser><c:idx val="0"/><c:tx><c:strRef><c:f>Sheet1!$B$1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>{name}</c:v></c:pt></c:strCache></c:strRef></c:tx><c:cat><c:strRef><c:f>Sheet1!$A$2:$A$4</c:f><c:strCache><c:ptCount val="3"/>{cats}</c:strCache></c:strRef></c:cat><c:val><c:numRef><c:f>Sheet1!$B$2:$B$4</c:f><c:numCache><c:formatCode>{fmt}</c:formatCode><c:ptCount val="3"/>{vals}</c:numCache></c:numRef></c:val></c:ser>"#
        )
    };
    format!(
        r#"<c:chartSpace {{ns}}><c:chart><c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>Monthly bookings</a:t></a:r></a:p></c:rich></c:tx></c:title><c:plotArea><c:layout/><c:barChart><c:barDir val="col"/>{}{}</c:barChart></c:plotArea></c:chart></c:chartSpace>"#,
        series("Bookings", ["1200", "1350", "990"], "General"),
        series("Growth", ["0.05", "0.125", "-0.2"], "0.0%"),
    )
}

const SMARTART: &str = r#"<dgm:dataModel {ns}><dgm:ptLst>
<dgm:pt modelId="{0}" type="doc"><dgm:prSet/><dgm:t><a:bodyPr/><a:p><a:endParaRPr/></a:p></dgm:t></dgm:pt>
<dgm:pt modelId="{1}"><dgm:prSet/><dgm:t><a:bodyPr/><a:p><a:r><a:t>Discover</a:t></a:r></a:p></dgm:t></dgm:pt>
<dgm:pt modelId="{2}" type="parTrans"><dgm:t><a:bodyPr/><a:p><a:r><a:t>connector junk</a:t></a:r></a:p></dgm:t></dgm:pt>
<dgm:pt modelId="{3}" type="node"><dgm:prSet/><dgm:t><a:bodyPr/><a:p><a:r><a:t>Deliver</a:t></a:r></a:p></dgm:t></dgm:pt>
<dgm:pt modelId="{4}" type="pres"><dgm:prSet/></dgm:pt>
</dgm:ptLst></dgm:dataModel>"#;

/// The main fixture: eight slides whose files are numbered differently from
/// their order, two p14 sections.
fn deck() -> Pptx {
    let title_slide = SlideSpec {
        notes: Some("Welcome everyone and introduce the agenda.".into()),
        ..slide(
            3,
            [
                ph("ctrTitle", None, &[(0, "Quarterly Review")]),
                ph("subTitle", Some(1), &[(0, "Prepared by Finance")]),
                ph("sldNum", Some(12), &[(0, "4242")]),
                ph("dt", Some(10), &[(0, "12/15/2026")]),
                ph("ftr", Some(11), &[(0, "Confidential footer")]),
            ]
            .concat(),
        )
    };
    let group = r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="20" name="Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="3000000"/><a:ext cx="100" cy="100"/><a:chOff x="0" y="0"/><a:chExt cx="100" cy="100"/></a:xfrm></p:grpSpPr>"#.to_string()
        + &text_box(0, 20, "Group second")
        + &text_box(0, 10, "Group first")
        + "</p:grpSp>";
    let alternate = format!(
        r#"<mc:AlternateContent><mc:Choice Requires="p14">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
        text_box(0, 4_500_000, "Choice text"),
        text_box(0, 4_500_000, "Fallback text")
    );
    let overview = slide(
        1,
        [
            text_box(0, 5_000_000, "Bottom box"),
            alternate,
            text_box(0, 4_000_000, "After group"),
            group,
            ph(
                "",
                Some(1),
                &[(0, "Body from layout position"), (1, "Second level point")],
            ),
            text_box(0, 1_000_000, "Top box"),
            ph("title", None, &[(0, "Market Overview")]),
        ]
        .concat(),
    );
    let table = format!(
        r#"<a:tbl><a:tblPr firstRow="1"/><a:tblGrid><a:gridCol w="1"/><a:gridCol w="1"/><a:gridCol w="1"/></a:tblGrid><a:tr h="1">{}{}{}</a:tr><a:tr h="1">{}{}{}</a:tr><a:tr h="1">{}{}{}</a:tr><a:tr h="1">{}{}{}</a:tr></a:tbl>"#,
        cell("Region", ""),
        cell("Q1", ""),
        cell("Q2", ""),
        cell("North", r#" rowSpan="2""#),
        cell("10", ""),
        cell("20", ""),
        cell("", r#" vMerge="1""#),
        cell("11", ""),
        cell("21", ""),
        cell("South both quarters", r#" gridSpan="2""#),
        cell("", r#" hMerge="1""#),
        cell("30", ""),
    );
    let revenue = SlideSpec {
        parts: vec![(
            "rId20",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart",
            "charts/chart1.xml",
            chart_part(),
        )],
        ..slide(
            2,
            [
                ph("title", None, &[(0, "Revenue by Region")]),
                frame(1_500_000, &table),
                frame(4_000_000, r#"<c:chart r:id="rId20"/>"#),
            ]
            .concat(),
        )
    };
    let process = SlideSpec {
        hidden: true,
        parts: vec![(
            "rId30",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/diagramData",
            "diagrams/data1.xml",
            SMARTART.into(),
        )],
        ..slide(
            4,
            [
                ph("title", None, &[(0, "Process")]),
                frame(
                    1_500_000,
                    r#"<dgm:relIds r:dm="rId30" r:lo="rId31" r:qs="rId32" r:cs="rId33"/>"#,
                ),
            ]
            .concat(),
        )
    };
    let empty = slide(5, "");
    let pictures = slide(
        6,
        [
            picture("Company logo"),
            picture("A close up of a logo&#10;&#10;Description automatically generated"),
        ]
        .concat(),
    );
    let missing = SlideSpec {
        present: false,
        ..slide(7, "")
    };
    let closing = slide(
        8,
        [
            ph("title", None, &[(0, "Closing")]),
            text_box(0, 2_000_000, "Thank you for listening"),
        ]
        .concat(),
    );
    Pptx {
        slides: vec![
            title_slide,
            overview,
            revenue,
            process,
            empty,
            pictures,
            missing,
            closing,
        ],
        sections: vec![("Intro", vec![0, 1]), ("Details", vec![2, 3, 4, 5, 6, 7])],
        core_title: Some("Board Deck 2026"),
    }
}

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

fn read(env: &TestEnv, target: ReadTarget) -> String {
    env.engine
        .read(&ReadRequest {
            target,
            context_bytes: 0,
            max_bytes: 10_000_000,
        })
        .unwrap()
        .text
}

fn full_text(env: &TestEnv, id: i64) -> String {
    read(
        env,
        ReadTarget::Bytes {
            document_id: id,
            start: 0,
            end: None,
        },
    )
}

fn slide_text(env: &TestEnv, id: i64, n: u32) -> String {
    read(
        env,
        ReadTarget::Pages {
            document_id: id,
            first: n,
            last: Some(n),
        },
    )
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

#[test]
fn slides_are_pages_with_sections_and_exact_text() {
    let (env, c) = index(|dir| deck().write(&dir.join("board.pptx")));
    let d = doc(&env, c, "board.pptx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    assert_eq!(d.kind, "presentation");
    assert_eq!(d.title.as_deref(), Some("Board Deck 2026"));
    assert_eq!(d.page_count, Some(8));
    assert_eq!(d.blank_pages, Some(3));
    assert_eq!(d.pages_without_text, Some(0));

    let pages = env.engine.pages(d.id).unwrap();
    let nums: Vec<(u32, bool)> = pages.iter().map(|p| (p.page_no, p.has_text)).collect();
    assert_eq!(
        nums,
        [
            (1, true),
            (2, true),
            (3, true),
            (4, true),
            (5, false),
            (6, false),
            (7, false),
            (8, true)
        ]
    );
    assert!(
        pages
            .iter()
            .all(|p| p.width == Some(720.0) && p.height == Some(540.0) && !p.has_images)
    );

    let outline = env.engine.outline(d.id).unwrap();
    let entries: Vec<(u8, &str, Option<u32>)> = outline
        .sections
        .iter()
        .map(|s| (s.level, s.title.as_str(), s.page_start))
        .collect();
    assert_eq!(
        entries,
        [
            (1, "Intro", Some(1)),
            (2, "Quarterly Review", Some(1)),
            (2, "Market Overview", Some(2)),
            (1, "Details", Some(3)),
            (2, "Revenue by Region", Some(3)),
            (2, "Process (hidden)", Some(4)),
            (2, "Slide 5", Some(5)),
            (2, "Slide 6", Some(6)),
            (2, "Slide 7", Some(7)),
            (2, "Closing", Some(8)),
        ]
    );

    // Title slide: footer, date and slide number dropped; notes on the
    // same page after their label, without the notes page's own number.
    assert_eq!(
        slide_text(&env, d.id, 1),
        "Quarterly Review\n\nPrepared by Finance\n\nSpeaker notes:\n\nWelcome everyone and introduce the agenda.\n\n"
    );
    // Title first, then by position: the body placeholder takes the
    // layout's y, the group sorts as a unit at its own position, one
    // AlternateContent branch only.
    assert_eq!(
        slide_text(&env, d.id, 2),
        "Market Overview\n\nTop box\n\nBody from layout position\n  Second level point\n\nGroup first\n\nGroup second\n\nAfter group\n\nChoice text\n\nBottom box\n\n"
    );
    assert_eq!(
        slide_text(&env, d.id, 3),
        "Revenue by Region\n\nRegion | Q1 | Q2\nNorth | 10 | 20\nNorth | 11 | 21\nSouth both quarters |  | 30\n\nChart: Monthly bookings\n\nCategory | Bookings | Growth\nJan | 1200 | 5%\nFeb | 1350 | 12.5%\nMar | 990 | -20%\n\n"
    );
    assert_eq!(slide_text(&env, d.id, 4), "Process\n\nDiscover\nDeliver\n\n");
    assert_eq!(slide_text(&env, d.id, 6), "[Image: Company logo]\n\n");
    assert_eq!(slide_text(&env, d.id, 8), "Closing\n\nThank you for listening\n\n");

    let text = full_text(&env, d.id);
    for never in [
        "Master",
        "Layout",
        "Confidential",
        "12/15/2026",
        "4242",
        "4711",
        "Fallback",
        "junk",
        "automatically",
    ] {
        assert!(!text.contains(never), "{never} leaked into the text");
    }
    assert_eq!(text.matches("Choice text").count(), 1);

    // Search hits cite the slide.
    let hit = &search(&env, "agenda").hits[0];
    assert!(hit.reference.contains("/p1"), "{}", hit.reference);
    assert_eq!(hit.page_start, Some(1));
    let hit = &search(&env, "Bookings").hits[0];
    assert!(hit.reference.contains("/p3"), "{}", hit.reference);
    assert!(hit.section.contains("Details › Revenue by Region"), "{}", hit.section);
    // Every slide is its own passage, even a short closing slide: the hit
    // cites that slide alone, under its own title.
    let hit = &search(&env, "listening").hits[0];
    assert!(hit.reference.contains("/p8"), "{}", hit.reference);
    assert_eq!((hit.page_start, hit.page_end), (Some(8), Some(8)));
    assert!(hit.section.ends_with("Closing"), "{}", hit.section);
    let hit = &search(&env, "Discover Deliver").hits[0];
    assert!(hit.reference.contains("/p4"), "{}", hit.reference);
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
    let (env, c) = index(|dir| deck().write(&dir.join("board.pptx")));
    let d = doc(&env, c, "board.pptx");
    let mut sink = Collect::default();
    agentshelf_core::parse::parse(
        DocKind::Presentation,
        Path::new(&d.path),
        &ParseContext::default(),
        &mut sink,
    )
    .unwrap();
    let joined: String = sink.0.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(joined, full_text(&env, d.id));
    assert!(sink.0.iter().all(|b| b.page.is_some()));
}

#[test]
fn without_sections_slides_are_top_level_and_titled_from_the_first_slide() {
    let (env, c) = index(|dir| {
        Pptx {
            slides: vec![
                slide(2, text_box(0, 0, "No title here")),
                slide(1, ph("title", None, &[(0, "Second slide title")])),
            ],
            core_title: Some("PowerPoint Presentation"),
            ..Pptx::default()
        }
        .write(&dir.join("plain.pptx"))
    });
    let d = doc(&env, c, "plain.pptx");
    assert_eq!(d.status, "indexed", "{:?}", d.error);
    assert_eq!(d.title.as_deref(), Some("Second slide title"));
    let outline = env.engine.outline(d.id).unwrap();
    let entries: Vec<(u8, &str)> = outline.sections.iter().map(|s| (s.level, s.title.as_str())).collect();
    assert_eq!(entries, [(1, "Slide 1"), (1, "Second slide title")]);
    assert_eq!(full_text(&env, d.id), "No title here\n\nSecond slide title\n\n");
}

#[test]
fn unreadable_files_get_clear_errors() {
    let (env, c) = index(|dir| {
        let magic = [0xD0u8, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        std::fs::write(dir.join("legacy.pptx"), [&magic[..], &[0u8; 600]].concat()).unwrap();
        std::fs::write(dir.join("plain.pptx"), b"just some text, not a zip").unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(dir.join("empty.pptx")).unwrap());
        z.start_file("docProps/app.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(b"<Properties/>").unwrap();
        z.finish().unwrap();
    });
    let error = |name: &str| {
        let d = doc(&env, c, name);
        assert_eq!(d.status, "error", "{name}");
        d.error.unwrap_or_default()
    };
    assert!(error("legacy.pptx").contains("97–2003"));
    assert!(error("legacy.pptx").contains(".pptx"));
    assert!(error("plain.pptx").contains("not a valid Office file"));
    assert!(error("empty.pptx").contains("ppt/presentation.xml is missing"));
}
