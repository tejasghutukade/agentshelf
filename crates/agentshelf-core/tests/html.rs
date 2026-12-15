//! End-to-end: web pages written in the test, indexed through the engine,
//! then outlined (with anchors), searched and read.

mod common;

use std::path::Path;

use agentshelf_core::parse::{Block, BlockSink, DocKind, ParseContext};
use agentshelf_core::read::{ReadRequest, ReadTarget};
use agentshelf_core::search::{SearchMode, SearchRequest};
use common::TestEnv;

const DOCS_PAGE: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><title>Install · MyLib docs</title></head><body>
<header class="site"><a href="/">MyLib</a><div role="search"><input placeholder="Search docs"><button>Go</button></div></header>
<nav class="sidebar"><ul><li><a href="/install">Install</a></li><li><a href="/api">API reference</a></li></ul></nav>
<main><article>
<h1 id="install">Install<a class="headerlink" href="#install" title="Permalink to this heading">¶</a></h1>
<p>MyLib needs Python 3.11 or newer. Install it from the package index.</p>
<div role="tablist"><button role="tab">pip</button><button role="tab">conda</button></div>
<div role="tabpanel" hidden><pre>pip install x</pre></div>
<div role="tabpanel"><pre>conda install x</pre></div>
</article>
<aside><p>On this page</p><ul><li><a href="#install">Install</a></li></ul></aside>
</main>
<footer><p>Copyright 2026 MyLib authors</p></footer>
</body></html>"##;

const BLOG: &str = r#"<html><head><title>How X works — Blog</title></head><body>
<div role="dialog" aria-label="Cookies"><p>We use cookies to improve your experience.</p><button>Accept</button></div>
<h1 id="how">How X works</h1>
<p>X turns the flux capacitor sideways so the gearbox never overheats.</p>
<h2 id="design">Design</h2>
<p>The design keeps every part replaceable.</p>
<figure><img src="d.png" alt="Exploded view of the gearbox"><figcaption>Figure 1: parts of X.</figcaption></figure>
</body></html>"#;

const REPORT: &str = r#"<html><head><title>Quarterly report</title></head><body>
<table width="100%"><tr><td>
<h1 id="q3">Q3 results</h1>
<p>Revenue rose in every region.</p>
<table><caption>Revenue by region</caption>
<thead><tr><th rowspan="2">Region</th><th colspan="2">2024</th></tr><tr><th>Revenue</th><th>Units</th></tr></thead>
<tbody><tr><td>North</td><td>1,200</td><td>40</td></tr><tr><td>Southwest</td><td>950</td><td>31</td></tr></tbody>
</table>
</td><td><p>Prepared by finance.</p></td></tr></table>
</body></html>"#;

const CODE: &str = "<html><body><h1>Snippets</h1><pre>\n    indented()\n\tx</pre></body></html>";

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

fn index() -> (TestEnv, i64) {
    let env = TestEnv::new();
    let files = env.files();
    std::fs::write(files.join("install.html"), DOCS_PAGE).unwrap();
    std::fs::write(files.join("blog.htm"), BLOG).unwrap();
    std::fs::write(files.join("report.xhtml"), REPORT).unwrap();
    std::fs::write(files.join("code.html"), CODE).unwrap();
    let mut latin = b"<html><head><meta charset=\"windows-1252\"><title>Menu</title></head><body><p>Caf".to_vec();
    latin.extend_from_slice(&[0xE9, b' ', 0x96, b' ']);
    latin.extend_from_slice(b"open daily</p></body></html>");
    std::fs::write(files.join("menu.html"), latin).unwrap();
    std::fs::write(
        files.join("app.html"),
        r#"<html><head><title>App</title><script type="module" src="/main.js"></script></head><body><div id="root"></div></body></html>"#,
    )
    .unwrap();
    std::fs::write(
        files.join("frames.html"),
        r#"<html><frameset cols="50%,50%"><frame src="a.html"><frame src="b.html"></frameset></html>"#,
    )
    .unwrap();
    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &files).unwrap();
    let report = env.engine.sync(c.id, &mut |_| {}).unwrap();
    assert_eq!(report.failed, 0, "{report:?}");
    assert_eq!(report.added, 7, "{report:?}");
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

fn search(env: &TestEnv, q: &str) -> agentshelf_core::search::SearchResponse {
    env.engine
        .search(&SearchRequest {
            query: q.into(),
            collection_id: None,
            document_id: None,
            mode: SearchMode::Words,
            limit: 10,
        })
        .unwrap()
}

fn outline(env: &TestEnv, id: i64) -> Vec<(u8, String, Option<String>)> {
    env.engine
        .outline(id)
        .unwrap()
        .sections
        .into_iter()
        .map(|s| (s.level, s.title, s.anchor))
        .collect()
}

#[test]
fn docs_page_outline_anchor_and_text() {
    let (env, c) = index();
    let d = doc(&env, c, "install.html");
    assert_eq!(d.title.as_deref(), Some("Install"));
    assert_eq!(
        outline(&env, d.id),
        [(1, "Install".to_string(), Some("install".to_string()))]
    );
    let text = full_text(&env, d.id);
    assert!(text.contains("pip install x"), "{text}");
    for gone in ["¶", "API reference", "On this page", "Copyright", "Search docs"] {
        assert!(!text.contains(gone), "{gone:?} in {text}");
    }
}

#[test]
fn search_hits_read_back_exactly() {
    let (env, c) = index();
    let blog = doc(&env, c, "blog.htm");
    assert_eq!(blog.title.as_deref(), Some("How X works"));
    assert_eq!(
        outline(&env, blog.id),
        [
            (1, "How X works".to_string(), Some("how".to_string())),
            (2, "Design".to_string(), Some("design".to_string()))
        ]
    );
    let text = full_text(&env, blog.id);
    assert!(!text.contains("cookies"));
    assert!(text.contains("Exploded view of the gearbox\n\nFigure 1: parts of X."));

    let hits = search(&env, "flux capacitor gearbox");
    let top = &hits.hits[0];
    assert!(top.path.ends_with("blog.htm"));
    let passage = read(
        &env,
        ReadTarget::Ref {
            reference: top.reference.clone(),
        },
    );
    assert_eq!(passage, text[top.byte_start as usize..top.byte_end as usize]);
    assert!(passage.contains("flux capacitor"));
    assert!(search(&env, "cookies experience").hits.is_empty());
}

#[test]
fn layout_table_with_a_data_table_inside() {
    let (env, c) = index();
    let d = doc(&env, c, "report.xhtml");
    assert_eq!(d.title.as_deref(), Some("Q3 results"));
    assert_eq!(
        outline(&env, d.id),
        [(1, "Q3 results".to_string(), Some("q3".to_string()))]
    );
    let text = full_text(&env, d.id);
    assert!(
        text.contains(
            "Revenue by region\n\nRegion | 2024 Revenue | 2024 Units\nNorth | 1,200 | 40\nSouthwest | 950 | 31\n\n"
        ),
        "{text}"
    );
    assert!(text.ends_with("Prepared by finance.\n\n"));
    let top = &search(&env, "Southwest").hits[0];
    assert!(top.path.ends_with("report.xhtml"));
}

#[test]
fn code_encoding_js_and_framesets() {
    let (env, c) = index();
    let code = doc(&env, c, "code.html");
    assert_eq!(full_text(&env, code.id), "Snippets\n\n    indented()\n\tx\n\n");

    let menu = doc(&env, c, "menu.html");
    assert_eq!(full_text(&env, menu.id), "Café – open daily\n\n");

    let app = doc(&env, c, "app.html");
    assert_eq!(app.chunk_count, Some(0));
    assert_eq!(
        app.notice.as_deref(),
        Some("No readable text: this page is rendered by JavaScript.")
    );

    let frames = doc(&env, c, "frames.html");
    assert_eq!(frames.chunk_count, Some(0));
    assert_eq!(frames.notice, None);
}

#[test]
fn blocks_concatenate_to_the_stored_text() {
    let (env, c) = index();
    for name in ["install.html", "blog.htm", "report.xhtml", "code.html", "menu.html"] {
        let d = doc(&env, c, name);
        let mut sink = Collect::default();
        agentshelf_core::parse::parse(DocKind::Html, Path::new(&d.path), &ParseContext::default(), &mut sink).unwrap();
        let joined: String = sink.0.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(joined, full_text(&env, d.id), "{name}");
    }
}

/// A saved web page's `Page_files/` folder (ads, trackers, frames) is not
/// indexed; a folder that merely ends in `_files` is.
#[test]
fn saved_page_asset_folders_are_skipped() {
    let env = TestEnv::new();
    let files = env.files();
    std::fs::write(
        files.join("Guide.html"),
        "<html><body><h1>Guide</h1><p>Real content.</p></body></html>",
    )
    .unwrap();
    std::fs::create_dir_all(files.join("Guide_files")).unwrap();
    std::fs::write(
        files.join("Guide_files/ad.html"),
        "<html><body><p>Buy now</p></body></html>",
    )
    .unwrap();
    std::fs::create_dir_all(files.join("project_files")).unwrap();
    std::fs::write(files.join("project_files/notes.txt"), "kept").unwrap();
    let c = env.engine.ensure_collection("default").unwrap();
    env.engine.add_source(c.id, &files).unwrap();
    let report = env.engine.sync(c.id, &mut |_| {}).unwrap();
    let paths: Vec<String> = report.items.iter().map(|i| i.path.clone()).collect();
    assert_eq!(report.added, 2, "{paths:?}");
    assert!(paths.iter().all(|p| !p.contains("Guide_files")), "{paths:?}");
}
