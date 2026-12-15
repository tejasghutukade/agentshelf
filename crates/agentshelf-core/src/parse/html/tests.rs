use super::*;
use crate::parse::{Block, BlockKind};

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
        self.blocks.iter().map(|b| b.text.as_str()).collect()
    }
    fn joined(&self) -> String {
        self.blocks.iter().map(|b| b.text.as_str()).collect()
    }
    fn outline(&self) -> Vec<(u8, &str, Option<&str>)> {
        self.blocks
            .iter()
            .flat_map(|b| {
                b.sections
                    .iter()
                    .map(move |s| (s.level, s.title.as_str(), b.anchor.as_deref()))
            })
            .collect()
    }
}

fn run(html: &str) -> Sink {
    run_bytes(html.as_bytes())
}

fn run_bytes(bytes: &[u8]) -> Sink {
    let mut s = Sink::default();
    parse_bytes(bytes, &mut s).unwrap();
    s
}

const DOCS_PAGE: &str = r##"<!doctype html><html><head><title>Install · MyLib docs</title></head><body>
<header class="site"><a href="/">MyLib</a><div role="search"><input placeholder="Search"><button>Go</button></div></header>
<nav class="sidebar"><ul><li><a href="/install">Install</a></li><li><a href="/api">API reference</a></li></ul></nav>
<main><article>
<h1 id="install">Install<a class="headerlink" href="#install" title="Permalink">¶</a></h1>
<p>Get the package from the index.</p>
<div role="tablist"><button role="tab">pip</button><button role="tab">conda</button></div>
<div role="tabpanel" hidden><pre>pip install x</pre></div>
<div role="tabpanel"><pre>conda install x</pre></div>
</article>
<aside class="toc"><p>On this page</p><ul><li>Install</li></ul></aside>
</main>
<footer><p>Copyright MyLib authors</p></footer>
<script>window.analytics = 1;</script>
</body></html>"##;

#[test]
fn docs_page_keeps_the_article_and_drops_the_chrome() {
    let s = run(DOCS_PAGE);
    assert_eq!(s.title.as_deref(), Some("Install"));
    assert_eq!(s.outline(), [(1, "Install", Some("install"))]);
    let text = s.joined();
    assert!(text.contains("pip install x\n\n"), "{text}");
    assert!(text.contains("conda install x"));
    for gone in [
        "¶",
        "API reference",
        "On this page",
        "Copyright",
        "Search",
        "MyLib\n",
        "analytics",
        "pip\n",
    ] {
        assert!(!text.contains(gone), "{gone:?} in {text}");
    }
    assert_eq!(s.blocks[0].text, "Install\n\n");
    assert_eq!(s.blocks[2].kind, BlockKind::Code);
}

#[test]
fn article_page_title_dialog_and_figure() {
    let s = run(r#"<html><head><title>How X works — Blog</title></head><body>
        <div role="dialog" class="cookies"><p>We use cookies.</p><button>Accept</button></div>
        <h1>How X works</h1><p>X is a <em>small</em>   thing&nbsp;that
        works.</p>
        <h2 id="parts">Parts</h2>
        <figure><img src="a.png" alt="Diagram of the parts"><figcaption>Figure 1: the parts.</figcaption></figure>
        <h1>Appendix</h1><p>More.</p>
        </body></html>"#);
    // Two h1s: the title is <title> without the site suffix.
    assert_eq!(s.title.as_deref(), Some("How X works"));
    assert_eq!(
        s.texts(),
        [
            "How X works\n\n",
            "X is a small thing that works.\n\n",
            "Parts\n\n",
            "Diagram of the parts\n\n",
            "Figure 1: the parts.\n\n",
            "Appendix\n\n",
            "More.\n\n"
        ]
    );
    assert_eq!(s.outline()[1], (2, "Parts", Some("parts")));
}

#[test]
fn titles() {
    let t = |outs: &[Out], title: Option<&str>| choose_title(outs, title);
    let h1 = |s: &str| Out::Heading {
        level: 1,
        text: s.into(),
        anchor: None,
    };
    assert_eq!(t(&[h1("Only")], Some("Other | Site")).as_deref(), Some("Only"));
    assert_eq!(
        t(&[], Some("Raw - Title | Site")).as_deref(),
        Some("Raw - Title | Site")
    );
    assert_eq!(t(&[h1("A"), h1("B")], Some("A - x - Site")).as_deref(), Some("A - x"));
    assert_eq!(t(&[h1("A"), h1("B")], None).as_deref(), Some("A"));
    assert_eq!(strip_site("Plain"), "Plain");
}

#[test]
fn anchors_from_section_and_named_links() {
    let s = run(r#"<body><main>
        <section id="intro"><h2>Intro</h2><p>a</p></section>
        <a name="usage"></a>
        <h2>Usage</h2><p>b</p>
        <h2><a id="faq"></a>FAQ</h2><p>c</p>
        <h3>No anchor</h3><p>d</p>
        </main></body>"#);
    assert_eq!(
        s.outline(),
        [
            (2, "Intro", Some("intro")),
            (2, "Usage", Some("usage")),
            (2, "FAQ", Some("faq")),
            (3, "No anchor", None)
        ]
    );
}

#[test]
fn pre_is_kept_byte_for_byte() {
    let s = run(
        "<body><p>Run:</p><pre>\n    indented()\n\tx</pre><p>Inline <code>a  b</code> and <kbd>Ctrl</kbd>.</p></body>",
    );
    assert_eq!(
        s.texts(),
        ["Run:\n\n", "    indented()\n\tx\n\n", "Inline a b and Ctrl.\n\n"]
    );
    assert_eq!(s.blocks[1].kind, BlockKind::Code);
}

#[test]
fn breaks_soft_hyphens_and_zero_width() {
    let s = run("<p>line one<br>line\u{ad}two\u{200b} <br>\n  three</p>");
    assert_eq!(s.texts(), ["line one\nlinetwo\nthree\n\n"]);
}

#[test]
fn lists_with_markers_nesting_start_and_reversed() {
    let s = run(r#"<body>
        <ol start="3"><li>three</li><li>four<ul><li>nested <b>bold</b></li><li><p>para one</p><p>para two</p></li></ul></li></ol>
        <ol reversed><li>c</li><li>b</li><li value="10">ten</li><li>nine</li></ol>
        <ul><li>x<br>y</li></ul>
        </body>"#);
    assert_eq!(
        s.texts(),
        [
            "3. three\n4. four\n  - nested bold\n  - para one\n    para two\n\n",
            "4. c\n3. b\n10. ten\n9. nine\n\n",
            "- x\n  y\n\n"
        ]
    );
    assert!(s.blocks.iter().all(|b| b.kind == BlockKind::List));
}

#[test]
fn definition_lists() {
    let s = run("<dl><dt>Term</dt><dd>First meaning</dd><dd>Second</dd><div><dt>Other</dt><dd>Def</dd></div></dl>");
    assert_eq!(s.texts(), ["Term\n  First meaning\n  Second\nOther\n  Def\n\n"]);
}

#[test]
fn hidden_content_is_dropped() {
    let s = run(r#"<body><p>visible</p><p hidden>h1</p><p aria-hidden="true">h2</p>
        <p style="color:red; display: none">h3</p><div style="visibility:hidden">h4</div>
        <details><summary>More</summary><div hidden>details body</div></details>
        <p hidden="until-found">findable</p></body>"#);
    assert_eq!(
        s.texts(),
        ["visible\n\n", "More\n\n", "details body\n\n", "findable\n\n"]
    );
}

#[test]
fn layout_table_with_nested_data_table() {
    let s = run(r#"<body><table><tr><td><h1>Report</h1><p>Intro text.</p>
        <table><caption>Sales</caption>
          <thead><tr><th rowspan="2">Region</th><th colspan="2">2024</th></tr>
                 <tr><th>Revenue</th><th>Units</th></tr></thead>
          <tbody><tr><td rowspan="2">North</td><td colspan="2">n/a</td></tr>
                 <tr><td>10</td><td>5</td></tr>
                 <tr><td>South</td><td>7</td><td>3</td></tr></tbody>
        </table></td><td><p>Side cell.</p></td></tr></table></body>"#);
    assert_eq!(s.title.as_deref(), Some("Report"));
    assert_eq!(
        s.texts(),
        [
            "Report\n\n",
            "Intro text.\n\n",
            "Sales\n\n",
            "Region | 2024 Revenue | 2024 Units\nNorth | n/a\nNorth | 10 | 5\nSouth | 7 | 3\n\n",
            "Side cell.\n\n"
        ]
    );
    assert_eq!(s.blocks[3].kind, BlockKind::Table);
}

#[test]
fn data_table_detection() {
    let doc = |h: &str| Html::parse_document(h);
    let first_table = |d: &Html| {
        let sel = Selector::parse("table").unwrap();
        table::is_data(d.select(&sel).next().unwrap())
    };
    let grid = |rows: usize, cols: usize| {
        let row = format!("<tr>{}</tr>", "<td>x</td>".repeat(cols));
        format!("<table>{}</table>", row.repeat(rows))
    };
    assert!(!first_table(&doc(&grid(1, 8))));
    assert!(!first_table(&doc(&grid(8, 1))));
    assert!(!first_table(&doc(&grid(2, 2))));
    assert!(first_table(&doc(&grid(10, 2))));
    assert!(first_table(&doc(&grid(2, 5))));
    assert!(first_table(&doc(&grid(3, 4))));
    assert!(!first_table(&doc(
        r#"<table role="presentation"><thead><tr><th>a</th></tr></thead></table>"#
    )));
    assert!(first_table(&doc(
        "<table><tr><th>a</th></tr><tr><td>b</td></tr></table>"
    )));
}

#[test]
fn leading_th_rows_are_the_header_and_spans_are_capped() {
    let s = run(
        r#"<table><tr><th>Name</th><th>Value</th></tr><tr><td colspan="99999">wide</td></tr>
        <tr><td rowspan="0">down</td><td>1</td></tr><tr><td>2</td></tr></table>"#,
    );
    assert_eq!(s.texts(), ["Name | Value\nwide\ndown | 1\ndown | 2\n\n"]);
}

#[test]
fn windows_1252_declared_in_meta() {
    let mut bytes = b"<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1252\"></head><body><p>caf".to_vec();
    bytes.push(0xE9);
    bytes.extend_from_slice(b"</p></body></html>");
    assert_eq!(run_bytes(&bytes).texts(), ["café\n\n"]);
    // Undeclared and not UTF-8: windows-1252 too.
    let mut plain = b"<p>na".to_vec();
    plain.push(0xEF);
    plain.extend_from_slice(b"ve</p>");
    assert_eq!(run_bytes(&plain).texts(), ["naïve\n\n"]);
}

#[test]
fn utf8_mis_declared_as_latin1() {
    let s = run(r#"<html><head><meta charset="iso-8859-1"></head><body><p>café — ok</p></body></html>"#);
    assert_eq!(s.texts(), ["café — ok\n\n"]);
}

#[test]
fn bom_and_utf16_declarations() {
    let mut bytes = vec![0xFF, 0xFE];
    for u in "<p>wide é</p>".encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    assert_eq!(run_bytes(&bytes).texts(), ["wide é\n\n"]);
    assert_eq!(
        encoding::prescan(b"<!-- <meta charset=koi8-r> --><meta charset='utf-16le'>"),
        Some(encoding_rs::UTF_8)
    );
    assert_eq!(
        encoding::prescan(b"<html><head><meta name=x content=y><meta charset = \"Shift_JIS\" >"),
        Some(encoding_rs::SHIFT_JIS)
    );
    assert_eq!(encoding::prescan(b"<p>no meta</p>"), None);
}

#[test]
fn js_only_page_gives_a_notice() {
    let s = run(r#"<html><head><title>App</title><script src="/app.js"></script></head>
        <body><noscript>You need to enable JavaScript to run this app.</noscript><div id="root"></div></body></html>"#);
    assert!(s.blocks.is_empty());
    assert_eq!(s.notices, [JS_NOTICE]);
    assert_eq!(s.title.as_deref(), Some("App"));
    let empty = run("<html><body><div></div></body></html>");
    assert!(empty.blocks.is_empty() && empty.notices.is_empty());
}

#[test]
fn frameset_has_no_blocks() {
    let s = run(
        r#"<html><head><title>Frames</title></head><frameset cols="50%,50%"><frame src="a.html"><frame src="b.html"><noframes><p>No frames</p></noframes></frameset></html>"#,
    );
    assert!(s.blocks.is_empty());
    assert_eq!(s.title.as_deref(), Some("Frames"));
}

#[test]
fn falls_back_to_the_body_when_main_is_tiny() {
    let long = "Real content in a sidebar layout. ".repeat(40);
    let s = run(&format!(
        "<body><main><p>Hi</p></main><aside><p>{long}</p></aside></body>"
    ));
    let text = s.joined();
    assert!(
        text.starts_with("Hi\n\n") && text.contains("sidebar layout"),
        "{text:.80}"
    );
}

#[test]
fn dominant_article_is_the_root() {
    let big = "Story text. ".repeat(100);
    let s = run(&format!(
        "<body><div class=promo><p>Promo blurb</p></div><article><h1>Story</h1><p>{big}</p></article><article><p>Teaser</p></article></body>"
    ));
    assert!(s.texts()[0] == "Story\n\n" && !s.joined().contains("Promo") && !s.joined().contains("Teaser"));
}

#[test]
fn headers_in_articles_and_svg_titles_stay() {
    let s = run(
        r#"<body><header><p>Site banner</p></header><main><article><header><h1>Post</h1><p>By Ann</p></header>
        <p>Text <svg><title>warning</title><path d=""/></svg> here.</p><footer><p>Tags: a</p></footer></article></main></body>"#,
    );
    assert_eq!(
        s.texts(),
        ["Post\n\n", "By Ann\n\n", "Text warning here.\n\n", "Tags: a\n\n"]
    );
}

#[test]
fn deep_nesting_does_not_overflow() {
    let n = 5000;
    let html = format!("{}<p>deep text</p>{}", "<div>".repeat(n), "</div>".repeat(n));
    let s = run(&html);
    assert!(s.joined().contains("deep text"));
}

#[test]
fn xhtml_is_read_the_same() {
    let s = run(r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd">
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>X</title></head><body><h1 id="a">Chapter</h1><p>Body<br/>text</p></body></html>"#);
    assert_eq!(s.texts(), ["Chapter\n\n", "Body\ntext\n\n"]);
    assert_eq!(s.outline(), [(1, "Chapter", Some("a"))]);
}
