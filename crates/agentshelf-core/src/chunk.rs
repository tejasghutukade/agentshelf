//! Structure-aware chunking.
//!
//! Chunks are the retrieval unit. They follow the document structure: a chunk
//! closes at a section start (and, in paged documents, at a page start once it
//! has some size), aims for `min..=max` bytes, and splits oversized blocks at
//! paragraph, line, sentence or word boundaries. A chunk with no real body
//! yet (a heading, a date line) is not closed at a section start: it joins
//! the section that follows, so headings are never stranded on their own.
//! Chunks partition the text exactly, like the blocks they come from.
//!
//! Sizes are in bytes (≈ 4 bytes per token for English) until the embedder's
//! tokenizer arrives in M3.

use crate::parse::{Block, BlockKind, Rect, best_cut};

#[derive(Debug, Clone, Copy)]
pub struct ChunkConfig {
    pub min_bytes: usize,
    pub max_bytes: usize,
}

impl Default for ChunkConfig {
    /// ≈ 300–800 tokens.
    fn default() -> Self {
        Self {
            min_bytes: 1200,
            max_bytes: 3200,
        }
    }
}

/// A finished chunk, positioned in the document text.
#[derive(Debug, Clone)]
pub struct ChunkDraft {
    pub byte_start: u64,
    pub byte_end: u64,
    pub page_start: Option<u32>,
    pub page_end: Option<u32>,
    pub text: String,
    /// Per-page bounding boxes (PDF only).
    pub boxes: Vec<(u32, Rect)>,
}

impl ChunkDraft {
    /// Rough token count, until a real tokenizer is wired in (M3).
    pub fn token_estimate(&self) -> i64 {
        (self.text.chars().count() as i64 + 3) / 4
    }
}

/// Below this much body text (bytes outside headings, ignoring whitespace),
/// an open chunk carries over into the next section instead of closing: a
/// heading, a date line or a one-line lead-in, but not a real short section.
pub const MIN_BODY_BYTES: usize = 80;

/// Incremental chunker: feed positioned blocks, collect chunks as they close.
pub struct Chunker {
    config: ChunkConfig,
    cur: Option<ChunkDraft>,
    /// Non-whitespace bytes of the open chunk that are not headings.
    body: usize,
}

impl Chunker {
    pub fn new(config: ChunkConfig) -> Self {
        Self {
            config,
            cur: None,
            body: 0,
        }
    }

    /// Bytes in the open chunk.
    pub fn open_len(&self) -> usize {
        self.cur.as_ref().map_or(0, |c| c.text.len())
    }

    /// Close the open chunk at a section start, unless it has too little body
    /// to stand alone (then it carries into the new section).
    pub fn close_for_section(&mut self) -> Option<ChunkDraft> {
        if self.body >= MIN_BODY_BYTES { self.take() } else { None }
    }

    /// Close the open chunk if it holds at least `min` bytes.
    pub fn close_if_at_least(&mut self, min: usize) -> Option<ChunkDraft> {
        if self.open_len() >= min { self.take() } else { None }
    }

    fn take(&mut self) -> Option<ChunkDraft> {
        self.body = 0;
        self.cur.take()
    }

    /// Add a block that starts at `offset` in the document text. Returns the
    /// chunks completed by this block (zero or more), in order.
    pub fn push(&mut self, offset: u64, block: &Block) -> Vec<ChunkDraft> {
        let mut out = Vec::new();
        if !block.sections.is_empty() {
            out.extend(self.close_for_section());
        }
        let mut rest: &str = &block.text;
        let mut pos = offset;
        while !rest.is_empty() {
            let cur_len = self.cur.as_ref().map_or(0, |c| c.text.len());
            let space = self.config.max_bytes.saturating_sub(cur_len);
            if rest.len() <= space {
                self.append(pos, rest, block);
                break;
            }
            // Doesn't fit. Close a chunk that is already big enough, or one
            // that leaves too little room to be worth topping up.
            if cur_len > 0 && (cur_len >= self.config.min_bytes || space < 200) {
                out.extend(self.take());
                continue;
            }
            let cut = best_cut(rest, space);
            self.append(pos, &rest[..cut], block);
            out.extend(self.take());
            pos += cut as u64;
            rest = &rest[cut..];
        }
        out
    }

    /// Close the last chunk.
    pub fn finish(&mut self) -> Option<ChunkDraft> {
        self.take()
    }

    fn append(&mut self, pos: u64, text: &str, block: &Block) {
        let cur = self.cur.get_or_insert_with(|| ChunkDraft {
            byte_start: pos,
            byte_end: pos,
            page_start: block.page,
            page_end: block.page,
            text: String::new(),
            boxes: Vec::new(),
        });
        debug_assert_eq!(cur.byte_end, pos, "chunks must be contiguous");
        cur.text.push_str(text);
        if block.kind != BlockKind::Heading {
            self.body += text.bytes().filter(|b| !b.is_ascii_whitespace()).count();
        }
        cur.byte_end = pos + text.len() as u64;
        if let Some(page) = block.page {
            cur.page_start = Some(cur.page_start.map_or(page, |p| p.min(page)));
            cur.page_end = Some(cur.page_end.map_or(page, |p| p.max(page)));
            if let Some(rect) = block.rect {
                match cur.boxes.iter_mut().find(|(p, _)| *p == page) {
                    Some((_, r)) => *r = r.union(rect),
                    None => cur.boxes.push((page, rect)),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::SectionStart;

    fn chunk_all(blocks: &[Block], config: ChunkConfig) -> Vec<ChunkDraft> {
        let mut c = Chunker::new(config);
        let mut out = Vec::new();
        let mut offset = 0u64;
        for b in blocks {
            out.extend(c.push(offset, b));
            offset += b.text.len() as u64;
        }
        out.extend(c.finish());
        out
    }

    fn para(text: &str) -> Block {
        Block::new(BlockKind::Paragraph, text.to_string())
    }

    #[test]
    fn chunks_partition_and_respect_limits() {
        let config = ChunkConfig {
            min_bytes: 100,
            max_bytes: 300,
        };
        let mut blocks: Vec<Block> = (0..40)
            .map(|i| para(&format!("Paragraph {i} has some words in it.\n\n")))
            .collect();
        blocks.push(para(&"A very long paragraph sentence. ".repeat(50)));
        let chunks = chunk_all(&blocks, config);
        let joined: String = chunks.iter().map(|c| c.text.as_str()).collect();
        let original: String = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(joined, original);
        let mut expected_start = 0;
        for c in &chunks {
            assert_eq!(c.byte_start, expected_start);
            assert_eq!(c.byte_end - c.byte_start, c.text.len() as u64);
            assert!(c.text.len() <= config.max_bytes, "chunk too large: {}", c.text.len());
            expected_start = c.byte_end;
        }
        // All but the last chunk should reach the minimum.
        assert!(
            chunks[..chunks.len() - 1]
                .iter()
                .all(|c| c.text.len() >= config.min_bytes)
        );
    }

    #[test]
    fn section_starts_close_the_current_chunk() {
        let config = ChunkConfig::default();
        let mut heading = Block::new(BlockKind::Heading, "# Two\n\n".into());
        heading.sections.push(SectionStart {
            level: 1,
            title: "Two".into(),
        });
        let intro = format!("{}\n\n", "intro text ".repeat(30));
        let blocks = vec![para(&intro), heading, para("body\n")];
        let chunks = chunk_all(&blocks, config);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].text, intro);
        assert!(chunks[1].text.starts_with("# Two"));
    }

    fn section(level: u8, title: &str) -> Block {
        let mut h = Block::new(
            BlockKind::Heading,
            format!("{} {title}\n\n", "#".repeat(level as usize)),
        );
        h.sections.push(SectionStart {
            level,
            title: title.into(),
        });
        h
    }

    #[test]
    fn headings_without_body_join_the_next_section() {
        let body = "Real content of the abstract, long enough to stand on its own. ".repeat(5);
        let blocks = vec![
            section(1, "Paper title"),
            section(2, "Abstract"),
            para(&format!("{body}\n\n")),
            section(2, "Method"),
            para("Short.\n"),
        ];
        let chunks = chunk_all(&blocks, ChunkConfig::default());
        assert_eq!(chunks.len(), 2, "{chunks:#?}");
        assert!(chunks[0].text.starts_with("# Paper title\n\n## Abstract"));
        assert!(chunks[1].text.starts_with("## Method"));
    }

    #[test]
    fn pages_and_boxes_are_tracked() {
        let mut a = para("page one text\n");
        a.page = Some(1);
        a.rect = Some(Rect {
            x0: 10.0,
            y0: 700.0,
            x1: 200.0,
            y1: 712.0,
        });
        let mut b = para("page two text\n");
        b.page = Some(2);
        b.rect = Some(Rect {
            x0: 10.0,
            y0: 600.0,
            x1: 150.0,
            y1: 612.0,
        });
        let chunks = chunk_all(&[a, b], ChunkConfig::default());
        assert_eq!(chunks.len(), 1);
        assert_eq!((chunks[0].page_start, chunks[0].page_end), (Some(1), Some(2)));
        assert_eq!(chunks[0].boxes.len(), 2);
    }
}
