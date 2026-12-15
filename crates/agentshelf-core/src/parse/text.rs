//! Plain-text parser. Streams the file line by line; paragraphs are separated
//! by blank lines, and long paragraphs are cut at line boundaries so no block
//! grows without bound (log files often have no blank lines at all).

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use super::{Block, BlockKind, BlockSink, best_cut};
use crate::error::{Error, Result};

/// Soft cap on a block's size; the chunker merges small blocks back together.
pub(crate) const MAX_BLOCK_BYTES: usize = 2048;

pub fn parse(path: &Path, sink: &mut dyn BlockSink) -> Result<()> {
    let file = File::open(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let reader = BufReader::with_capacity(256 * 1024, file);
    sink.start(None)?;
    parse_reader(reader, sink).map_err(|e| match e {
        Error::Io { source, .. } => Error::Io {
            path: path.to_path_buf(),
            source,
        },
        other => other,
    })
}

pub(crate) fn parse_reader(mut reader: impl BufRead, sink: &mut dyn BlockSink) -> Result<()> {
    let mut current = String::new();
    let mut after_blank = false;
    let mut raw = Vec::with_capacity(4096);
    loop {
        raw.clear();
        let n = reader.read_until(b'\n', &mut raw).map_err(|source| Error::Io {
            path: Default::default(),
            source,
        })?;
        if n == 0 {
            break;
        }
        // Invalid UTF-8 becomes U+FFFD; offsets then refer to the decoded text.
        let line = String::from_utf8_lossy(&raw);
        let blank = line.trim().is_empty();

        if !blank && after_blank && !current.is_empty() {
            flush(&mut current, sink)?;
        }
        after_blank = blank;

        if line.len() > MAX_BLOCK_BYTES {
            // A single huge line: emit what we have, then the line in pieces.
            if !current.is_empty() {
                flush(&mut current, sink)?;
            }
            let mut rest: &str = &line;
            while !rest.is_empty() {
                let cut = best_cut(rest, MAX_BLOCK_BYTES);
                sink.block(Block::new(BlockKind::Paragraph, rest[..cut].to_string()))?;
                rest = &rest[cut..];
            }
            continue;
        }
        if !current.is_empty() && current.len() + line.len() > MAX_BLOCK_BYTES && !blank {
            flush(&mut current, sink)?;
        }
        current.push_str(&line);
    }
    if !current.is_empty() {
        flush(&mut current, sink)?;
    }
    Ok(())
}

fn flush(current: &mut String, sink: &mut dyn BlockSink) -> Result<()> {
    sink.block(Block::new(BlockKind::Paragraph, std::mem::take(current)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[derive(Default)]
    pub(crate) struct Collect {
        pub title: Option<String>,
        pub blocks: Vec<Block>,
    }

    impl BlockSink for Collect {
        fn start(&mut self, title: Option<&str>) -> Result<()> {
            self.title = title.map(str::to_string);
            Ok(())
        }
        fn block(&mut self, block: Block) -> Result<()> {
            self.blocks.push(block);
            Ok(())
        }
    }

    fn run(input: &str) -> Vec<Block> {
        let mut c = Collect::default();
        parse_reader(input.as_bytes(), &mut c).unwrap();
        c.blocks
    }

    #[test]
    fn blocks_partition_the_input() {
        let input = "Para one line 1\nline 2\n\n\nPara two\r\n\r\nLast line without newline";
        let blocks = run(input);
        let joined: String = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(joined, input);
        assert_eq!(blocks.len(), 3);
        assert!(blocks[0].text.ends_with("\n\n\n"));
    }

    #[test]
    fn long_lines_and_paragraphs_are_capped() {
        let long_line = "word ".repeat(2000);
        let many_lines = "log entry number something\n".repeat(500);
        let input = format!("{long_line}\n{many_lines}");
        let blocks = run(&input);
        assert!(blocks.iter().all(|b| b.text.len() <= MAX_BLOCK_BYTES + 64));
        let joined: String = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(joined, input);
    }
}
