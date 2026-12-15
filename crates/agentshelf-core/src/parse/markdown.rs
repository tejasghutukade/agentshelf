//! Markdown parser. Top-level CommonMark blocks (headings, paragraphs, lists,
//! code, tables) become blocks; the bytes between them (blank lines) stay
//! attached to the preceding block, so blocks still partition the file.

use std::path::Path;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::{Block, BlockKind, BlockSink, SectionStart};
use crate::error::{Error, Result};

pub fn parse(path: &Path, sink: &mut dyn BlockSink) -> Result<()> {
    let bytes = std::fs::read(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let source = String::from_utf8_lossy(&bytes);
    parse_str(&source, sink)
}

struct Top {
    start: usize,
    kind: BlockKind,
    heading: Option<(u8, String)>,
}

pub(crate) fn parse_str(source: &str, sink: &mut dyn BlockSink) -> Result<()> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;

    let mut tops: Vec<Top> = Vec::new();
    let mut depth = 0usize;
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    let (kind, heading) = match &tag {
                        Tag::Heading { level, .. } => {
                            (BlockKind::Heading, Some((heading_level(*level), String::new())))
                        }
                        Tag::Paragraph | Tag::BlockQuote(_) => (BlockKind::Paragraph, None),
                        Tag::CodeBlock(_) => (BlockKind::Code, None),
                        Tag::List(_) => (BlockKind::List, None),
                        Tag::Table(_) => (BlockKind::Table, None),
                        _ => (BlockKind::Other, None),
                    };
                    tops.push(Top {
                        start: range.start,
                        kind,
                        heading,
                    });
                }
                depth += 1;
            }
            Event::End(end) => {
                depth = depth.saturating_sub(1);
                if depth == 0
                    && matches!(end, TagEnd::Heading(_))
                    && let Some(Top {
                        heading: Some((_, title)),
                        ..
                    }) = tops.last_mut()
                {
                    *title = title.trim().to_string();
                }
            }
            Event::Text(t) | Event::Code(t) if depth > 0 => {
                if let Some(Top {
                    heading: Some((_, title)),
                    ..
                }) = tops.last_mut()
                {
                    title.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak if depth > 0 => {
                if let Some(Top {
                    heading: Some((_, title)),
                    ..
                }) = tops.last_mut()
                {
                    title.push(' ');
                }
            }
            _ if depth == 0 => tops.push(Top {
                start: range.start,
                kind: BlockKind::Other,
                heading: None,
            }),
            _ => {}
        }
    }

    let title = tops.iter().find_map(|t| match &t.heading {
        Some((1, title)) if !title.is_empty() => Some(title.clone()),
        _ => None,
    });
    sink.start(title.as_deref())?;

    if tops.is_empty() {
        if !source.is_empty() {
            sink.block(Block::new(BlockKind::Paragraph, source.to_string()))?;
        }
        return Ok(());
    }
    // Leading bytes before the first block (rare) join the first block.
    tops[0].start = 0;
    for i in 0..tops.len() {
        let start = tops[i].start;
        let end = tops.get(i + 1).map_or(source.len(), |t| t.start);
        if end <= start {
            continue;
        }
        let mut block = Block::new(tops[i].kind, source[start..end].to_string());
        if let Some((level, title)) = &tops[i].heading
            && !title.is_empty()
        {
            block.sections.push(SectionStart {
                level: *level,
                title: title.clone(),
            });
        }
        sink.block(block)?;
    }
    Ok(())
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::text::tests::Collect;

    #[test]
    fn headings_become_sections_and_blocks_partition() {
        let src = "# Guide\n\nIntro text.\n\n## Install `tool`\n\n- a\n- b\n\n```sh\nrun it\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let mut c = Collect::default();
        parse_str(src, &mut c).unwrap();
        assert_eq!(c.title.as_deref(), Some("Guide"));
        let joined: String = c.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(joined, src);
        let sections: Vec<_> = c.blocks.iter().flat_map(|b| b.sections.clone()).collect();
        assert_eq!(sections.len(), 2);
        assert_eq!(
            sections[1],
            SectionStart {
                level: 2,
                title: "Install tool".into()
            }
        );
        assert!(c.blocks.iter().any(|b| b.kind == BlockKind::Code));
        assert!(c.blocks.iter().any(|b| b.kind == BlockKind::Table));
    }

    #[test]
    fn empty_and_plain_inputs() {
        let mut c = Collect::default();
        parse_str("", &mut c).unwrap();
        assert!(c.blocks.is_empty());
        let mut c = Collect::default();
        parse_str("just text", &mut c).unwrap();
        assert_eq!(c.blocks.len(), 1);
    }
}
