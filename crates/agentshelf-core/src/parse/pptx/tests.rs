use std::io::Write;

use super::graphics::{self, MAX_CHART_POINTS};
use super::*;
use crate::parse::xml::parse as xml_parse;

const NS: &str =
    r#"xmlns:a="a" xmlns:p="p" xmlns:r="r" xmlns:c="c" xmlns:dgm="d" xmlns:mc="mc" xmlns:p14="p14" xmlns:adec="adec""#;

fn node(xml: &str) -> Node {
    xml_parse(&xml.replace("{ns}", NS)).unwrap()
}

fn table_text(item: Option<Item>) -> (Option<Vec<String>>, Vec<Vec<String>>) {
    match item {
        Some(Item::Table { header, rows }) => (header, rows),
        other => panic!("not a table: {other:?}"),
    }
}

#[test]
fn paragraphs_are_lines_with_levels_breaks_and_fields() {
    let tx = node(
        r#"<p:txBody {ns}><a:bodyPr/>
        <a:p><a:r><a:t>Top </a:t></a:r><a:r><a:t>point</a:t></a:r></a:p>
        <a:p><a:pPr lvl="1"/><a:r><a:t>Sub</a:t></a:r><a:br/><a:r><a:t>wrapped</a:t></a:r></a:p>
        <a:p><a:pPr lvl="2"/><a:fld type="slidenum"><a:t>4</a:t></a:fld><a:r><a:t> deep</a:t></a:r></a:p>
        <a:p><a:endParaRPr/></a:p>
        </p:txBody>"#,
    );
    assert_eq!(text_body(&tx), "Top point\n  Sub\n  wrapped\n    4 deep");
}

#[test]
fn tables_keep_columns_aligned_through_merges() {
    let tbl = node(
        r#"<a:tbl {ns}><a:tblPr firstRow="1"/>
        <a:tr><a:tc><a:txBody><a:p><a:r><a:t>Region</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>Q1</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>Q2</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
        <a:tr><a:tc rowSpan="2"><a:txBody><a:p><a:r><a:t>North</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>10</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>20</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
        <a:tr><a:tc vMerge="1"><a:txBody><a:p/></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>11</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>21</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
        <a:tr><a:tc gridSpan="2"><a:txBody><a:p><a:r><a:t>Both</a:t></a:r></a:p></a:txBody></a:tc><a:tc hMerge="1"><a:txBody><a:p/></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>x</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
        <a:tr><a:tc gridSpan="2"><a:txBody><a:p><a:r><a:t>No placeholder</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>y</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
        </a:tbl>"#,
    );
    let (header, rows) = table_text(graphics::table(&tbl));
    assert_eq!(header.unwrap(), ["Region", "Q1", "Q2"]);
    assert_eq!(
        rows,
        [
            vec!["North", "10", "20"],
            vec!["North", "11", "21"],
            vec!["Both", "", "x"],
            vec!["No placeholder", "", "y"],
        ]
    );

    let plain = node(
        r#"<a:tbl {ns}><a:tr><a:tc><a:txBody><a:p><a:r><a:t>A</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl>"#,
    );
    let (header, rows) = table_text(graphics::table(&plain));
    assert!(header.is_none());
    assert_eq!(rows, [vec!["A"]]);
}

fn series(name: &str, cats: &[&str], vals: &[&str], format: &str) -> String {
    let cats: String = cats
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
        r#"<c:ser><c:tx><c:strRef><c:f>Sheet1!$B$1</c:f><c:strCache><c:pt idx="0"><c:v>{name}</c:v></c:pt></c:strCache></c:strRef></c:tx>
        <c:cat><c:strRef><c:strCache><c:ptCount val="3"/>{cats}</c:strCache></c:strRef></c:cat>
        <c:val><c:numRef><c:numCache><c:formatCode>{format}</c:formatCode>{vals}</c:numCache></c:numRef></c:val></c:ser>"#
    )
}

#[test]
fn charts_become_category_by_series_tables() {
    let xml = format!(
        r#"<c:chartSpace {{ns}}><c:chart><c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>Sales trend</a:t></a:r></a:p></c:rich></c:tx></c:title>
        <c:plotArea><c:layout/><c:barChart>{}{}</c:barChart><c:catAx/></c:plotArea></c:chart></c:chartSpace>"#,
        series(
            "2025",
            &["Jan", "Feb", "Mar"],
            &["100", "120.5", "0.30000000000000004"],
            "General"
        ),
        series("Share", &["Jan", "Feb", "Mar"], &["0.25", "0.5", "0.125"], "0%"),
    );
    let items = graphics::chart(&node(&xml));
    assert_eq!(items[0], Item::para("Chart: Sales trend"));
    let (header, rows) = table_text(items.get(1).cloned());
    assert_eq!(header.unwrap(), ["Category", "2025", "Share"]);
    assert_eq!(
        rows,
        [
            vec!["Jan", "100", "25%"],
            vec!["Feb", "120.5", "50%"],
            vec!["Mar", "0.3", "12.5%"]
        ]
    );
}

#[test]
fn scatter_charts_use_x_values_and_long_charts_are_capped() {
    let pts = |n: usize, f: &dyn Fn(usize) -> String| -> String {
        (0..n)
            .map(|i| format!(r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, f(i)))
            .collect()
    };
    let xml = format!(
        r#"<c:chartSpace {{ns}}><c:chart><c:plotArea><c:scatterChart><c:ser><c:tx><c:v>Fit</c:v></c:tx>
        <c:xVal><c:numRef><c:numCache>{}</c:numCache></c:numRef></c:xVal>
        <c:yVal><c:numRef><c:numCache>{}</c:numCache></c:numRef></c:yVal></c:ser></c:scatterChart></c:plotArea></c:chart></c:chartSpace>"#,
        pts(250, &|i| format!("{}", i * 2)),
        pts(250, &|i| format!("{}", i * 10)),
    );
    let items = graphics::chart(&node(&xml));
    let (header, rows) = table_text(items.first().cloned());
    assert_eq!(header.unwrap(), ["X", "Fit"]);
    assert_eq!(rows.len(), MAX_CHART_POINTS);
    assert_eq!(rows[3], ["6", "30"]);
    assert_eq!(items[1], Item::para("(50 more points not shown)"));
}

#[test]
fn smartart_keeps_content_nodes_only() {
    let data = node(
        r#"<dgm:dataModel {ns}><dgm:ptLst>
        <dgm:pt modelId="0" type="doc"><dgm:t><a:p><a:r><a:t>Doc</a:t></a:r></a:p></dgm:t></dgm:pt>
        <dgm:pt modelId="1"><dgm:t><a:bodyPr/><a:p><a:r><a:t>Plan</a:t></a:r></a:p></dgm:t></dgm:pt>
        <dgm:pt modelId="2" type="parTrans"><dgm:t><a:p><a:r><a:t>Hidden</a:t></a:r></a:p></dgm:t></dgm:pt>
        <dgm:pt modelId="3" type="node"><dgm:t><a:p><a:r><a:t>Build  it</a:t></a:r></a:p></dgm:t></dgm:pt>
        <dgm:pt modelId="4" type="pres"/>
        </dgm:ptLst></dgm:dataModel>"#,
    );
    assert_eq!(graphics::smartart(&data).as_deref(), Some("Plan\nBuild it"));
}

#[test]
fn alt_text_skips_automatic_and_decorative_images() {
    let pic = |attrs: &str, inner: &str| {
        node(&format!(
            r#"<p:cNvPr {{ns}} id="4" name="Picture 3" {attrs}>{inner}</p:cNvPr>"#
        ))
    };
    assert_eq!(
        alt_text(&pic(r#"descr="Team photo""#, "")).as_deref(),
        Some("Team photo")
    );
    assert_eq!(
        alt_text(&pic(
            "descr=\"A picture containing text&#10;&#10;Description automatically generated\"",
            ""
        )),
        None
    );
    let decorative = r#"<a:extLst><a:ext uri="{C183D7F6-B498-43B3-948B-1728B52AA6E4}"><adec:decorative val="1"/></a:ext></a:extLst>"#;
    assert_eq!(alt_text(&pic(r#"descr="Swoosh""#, decorative)), None);
    assert_eq!(alt_text(&pic("", "")), None);
}

#[test]
fn alternate_content_takes_one_branch() {
    let tree = node(
        r#"<p:spTree {ns}><mc:AlternateContent><mc:Choice Requires="p14"><p:sp/></mc:Choice><mc:Fallback><p:pic/></mc:Fallback></mc:AlternateContent>
        <mc:AlternateContent><mc:Fallback><p:graphicFrame/></mc:Fallback></mc:AlternateContent></p:spTree>"#,
    );
    let names: Vec<&str> = shape_children(&tree).iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["sp", "graphicFrame"]);
}

#[test]
fn placeholders_inherit_positions_from_layout_then_master() {
    let layout = node(
        r#"<p:sldLayout {ns}><p:cSld><p:spTree>
        <p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>
        <p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:cNvSpPr/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="10" y="2000"/><a:ext cx="1" cy="1"/></a:xfrm></p:spPr></p:sp>
        </p:spTree></p:cSld></p:sldLayout>"#,
    );
    let master = node(
        r#"<p:sldMaster {ns}><p:cSld><p:spTree>
        <p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="5" y="300"/></a:xfrm></p:spPr></p:sp>
        <p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="5" y="1500"/></a:xfrm></p:spPr></p:sp>
        </p:spTree></p:cSld></p:sldMaster>"#,
    );
    let inherited = Inherited {
        layout: Placeholders::from_part(&layout),
        master: Rc::new(Placeholders::from_part(&master)),
    };
    let ph = |xml: &str| node(&format!(r#"<p:ph {{ns}} {xml}/>"#));
    assert_eq!(inherited.position(&ph(r#"idx="1""#)), Some((2000, 10)));
    assert_eq!(inherited.position(&ph(r#"type="ctrTitle""#)), Some((300, 5)));
    assert_eq!(inherited.position(&ph(r#"type="subTitle" idx="7""#)), Some((1500, 5)));
    assert_eq!(inherited.position(&ph(r#"type="pic" idx="9""#)), Some((1500, 5)));
}

#[test]
fn sld_id_attributes_are_told_apart() {
    let rels: Rels = vec![(
        "rId7".into(),
        "http://x/relationships/slide".into(),
        "ppt/slides/slide2.xml".into(),
    )];
    for xml in [
        r#"<p:sldId {ns} id="256" r:id="rId7"/>"#,
        r#"<p:sldId {ns} r:id="rId7" id="256"/>"#,
    ] {
        assert_eq!(
            sld_id_entry(&node(xml), &rels),
            Entry {
                part: Some("ppt/slides/slide2.xml".into()),
                id: Some("256".into())
            }
        );
    }
}

/// Records everything a parser sends, including pages.
#[derive(Default)]
struct Record {
    title: Option<String>,
    blocks: Vec<Block>,
    pages: Vec<PageInfo>,
    starts: Vec<u32>,
}

impl BlockSink for Record {
    fn start(&mut self, title: Option<&str>) -> Result<()> {
        self.title = title.map(str::to_string);
        Ok(())
    }
    fn block(&mut self, block: Block) -> Result<()> {
        self.blocks.push(block);
        Ok(())
    }
    fn page_start(&mut self, page: u32) -> Result<()> {
        self.starts.push(page);
        Ok(())
    }
    fn page_end(&mut self, info: PageInfo) -> Result<()> {
        self.pages.push(info);
        Ok(())
    }
}

fn write_zip(path: &std::path::Path, files: &[(&str, String)]) {
    let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, data) in files {
        z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(data.replace("{ns}", NS).as_bytes()).unwrap();
    }
    z.finish().unwrap();
}

fn sp(x: i64, y: i64, text: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="9" name="TextBox"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="100" cy="100"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#
    )
}

#[test]
fn slides_without_a_list_are_read_by_number_and_shapes_sorted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deck.pptx");
    let slide = |body: &str, show: &str| {
        format!(
            r#"<p:sld {{ns}} {show}><p:cSld><p:spTree><p:nvGrpSpPr/><p:grpSpPr/>{body}</p:spTree></p:cSld></p:sld>"#
        )
    };
    write_zip(
        &path,
        &[
            (
                "ppt/presentation.xml",
                r#"<p:presentation {ns}><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#.into(),
            ),
            ("ppt/slides/slide10.xml", slide(&sp(0, 0, "ten"), "")),
            (
                "ppt/slides/slide2.xml",
                slide(
                    &format!("{}{}", sp(0, 900, "lower"), sp(0, 100, "upper")),
                    r#"show="0""#,
                ),
            ),
            ("ppt/slides/slide1.xml", slide("", "")),
        ],
    );
    let mut rec = Record::default();
    parse(&path, &mut rec).unwrap();
    assert_eq!(rec.starts, [1, 2, 3]);
    let pages: Vec<(u32, bool)> = rec.pages.iter().map(|p| (p.page, p.has_text)).collect();
    assert_eq!(pages, [(1, false), (2, true), (3, true)]);
    assert_eq!((rec.pages[0].width, rec.pages[0].height), (960.0, 540.0));
    let sections: Vec<(u32, String)> = rec
        .blocks
        .iter()
        .flat_map(|b| b.sections.iter().map(|s| (b.page.unwrap(), s.title.clone())))
        .collect();
    assert_eq!(
        sections,
        [
            (1, "Slide 1".to_string()),
            (2, "Slide 2 (hidden)".to_string()),
            (3, "Slide 3".to_string())
        ]
    );
    let text: String = rec.blocks.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(text, "upper\n\nlower\n\nten\n\n");
    assert_eq!(rec.title, None);
}
