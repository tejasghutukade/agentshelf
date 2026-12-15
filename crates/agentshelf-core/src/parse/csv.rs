//! CSV/TSV parser.
//!
//! The file is decoded (byte-order mark → UTF-8/UTF-16; else UTF-8 when
//! valid, else windows-1252), its delimiter sniffed (`,` `;` tab `|`; `.tsv`
//! is always tab) and its first record tested for a header. Each record is
//! one line like a spreadsheet row, `Row 12: Name: Ada | Amount: 1,234.50`,
//! numbered by record (record index + 1, as Excel shows it when the file has
//! no blank lines; quoted line breaks stay in their record). Field text is kept as written: numbers are not
//! reformatted.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use encoding_rs::{CoderResult, Decoder, Encoding, UTF_8, WINDOWS_1252};

use super::BlockSink;
use super::rich::{Emitter, Item};
use super::sheet::rows::{Packer, col_label, row_lines};
use super::sheet::value::{Kind, classify, squash};
use crate::error::{Error, Result};

/// Bytes looked at to choose the encoding and delimiter.
const SNIFF_BYTES: usize = 64 * 1024;
/// Records compared to decide whether the first one is a header.
const HEADER_SAMPLE: usize = 20;
const DELIMITERS: [u8; 4] = *b",;\t|";

pub fn parse(path: &Path, sink: &mut dyn BlockSink) -> Result<()> {
    parse_with_limit(path, sink, super::sheet::TEXT_LIMIT)
}

pub(crate) fn parse_with_limit(path: &Path, sink: &mut dyn BlockSink, limit: usize) -> Result<()> {
    let io = |source| Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(io)?;
    let mut head = Vec::new();
    file.by_ref()
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(io)?;
    let truncated = head.len() == SNIFF_BYTES;
    let encoding = detect_encoding(&head);
    let (sample, _) = encoding.decode_with_bom_removal(&head);
    let tsv = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tsv"));
    let delimiter = if tsv {
        b'\t'
    } else {
        sniff_delimiter(&sample, truncated)
    };
    let sample_records = records(&sample, delimiter, truncated, HEADER_SAMPLE + 1);
    let header = has_header(&sample_records);

    let input = DecodeReader::new(Cursor::new(head).chain(file), encoding);
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(input);

    let mut e = Emitter::start(sink, None)?;
    let mut labels: Vec<String> = Vec::new();
    let mut header_line: Option<(u32, Vec<String>)> = None;
    let mut width = 1u32;
    let mut packer = Packer::new(0, 0);
    let mut pending: Vec<Item> = Vec::new();
    let mut used = 0usize;
    let mut rows_written = 0usize;
    let mut stopped: Option<u32> = None;
    let mut last_row = 0u32;
    let mut record = csv::StringRecord::new();
    let mut index = 0usize;
    loop {
        let more = reader.read_record(&mut record).map_err(|err| Error::Parse {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
        if !more {
            break;
        }
        // Excel's row: quoted line breaks stay inside their record. (Blank
        // lines are skipped by the reader and not counted.)
        let row = index as u32 + 1;
        last_row = row;
        let first = index == 0;
        index += 1;
        if stopped.is_some() {
            continue;
        }
        let fields: Vec<String> = record.iter().map(field).collect();
        width = width.max(fields.len() as u32);
        if first && header {
            labels = fields
                .iter()
                .enumerate()
                .map(|(i, f)| if f.is_empty() { col_label(i as u32) } else { f.clone() })
                .collect();
            header_line = Some((row, fields));
            continue;
        }
        let bare = !header && width == 1;
        let named: Vec<(String, &str)> = fields
            .iter()
            .enumerate()
            .filter(|(_, f)| !f.is_empty())
            .map(|(i, f)| {
                let label = if bare {
                    String::new()
                } else {
                    labels.get(i).cloned().unwrap_or_else(|| col_label(i as u32))
                };
                (label, f.as_str())
            })
            .collect();
        if named.is_empty() {
            continue;
        }
        let pairs: Vec<(&str, &str)> = named.iter().map(|(l, v)| (l.as_str(), *v)).collect();
        let lines = row_lines(row, &pairs);
        let bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
        if used + bytes > limit {
            stopped = Some(row);
            continue;
        }
        used += bytes;
        rows_written += 1;
        packer.set_cols(0, width - 1);
        for l in lines {
            pending.extend(packer.push(row, &l));
        }
        for item in pending.drain(..) {
            e.push(item)?;
        }
    }
    if rows_written == 0
        && let Some((row, fields)) = header_line
    {
        // Only a header: still content.
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .filter(|f| !f.is_empty())
            .map(|f| ("", f.as_str()))
            .collect();
        for l in row_lines(row, &pairs) {
            pending.extend(packer.push(row, &l));
        }
    }
    pending.extend(packer.take());
    for item in pending {
        e.push(item)?;
    }
    if let Some(first) = stopped {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let rows = if last_row > first {
            format!("Rows {first}–{last_row}")
        } else {
            format!("Row {first}")
        };
        e.push(Item::para(format!("{rows} of {name} not indexed (size limit).")))?;
        e.sink().notice(&format!(
            "Only the first {} of this file's text is indexed; later rows are not searchable.",
            super::sheet::size(limit)
        ));
    }
    Ok(())
}

/// A field as written, trimmed; line breaks inside it become spaces.
fn field(f: &str) -> String {
    if f.contains(['\n', '\r', '\t']) {
        squash(f)
    } else {
        f.trim().to_string()
    }
}

/// Byte-order mark, else UTF-8 if the sample is valid UTF-8, else
/// windows-1252.
fn detect_encoding(head: &[u8]) -> &'static Encoding {
    if let Some((enc, _)) = Encoding::for_bom(head) {
        return enc;
    }
    match std::str::from_utf8(head) {
        Ok(_) => UTF_8,
        // Cut in the middle of a character at the end of the sample.
        Err(e) if e.error_len().is_none() => UTF_8,
        Err(_) => WINDOWS_1252,
    }
}

/// Parse up to `max` records of a sample (dropping a last one the sample may
/// have cut short).
fn records(sample: &str, delimiter: u8, truncated: bool, max: usize) -> Vec<Vec<String>> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(sample.as_bytes());
    let mut out: Vec<Vec<String>> = Vec::new();
    for rec in reader.records().take(max + 1) {
        let Ok(rec) = rec else { break };
        out.push(rec.iter().map(field).collect());
    }
    if truncated || out.len() > max {
        out.pop();
    }
    out
}

/// The delimiter that splits the sample's records most consistently into
/// more than one field.
fn sniff_delimiter(sample: &str, truncated: bool) -> u8 {
    let mut best = (b',', 0.0f64, 0usize);
    for d in DELIMITERS {
        let recs = records(sample, d, truncated, 50);
        let recs: Vec<&Vec<String>> = recs.iter().filter(|r| r.iter().any(|f| !f.is_empty())).collect();
        if recs.is_empty() {
            continue;
        }
        let mut counts = std::collections::HashMap::new();
        for r in &recs {
            *counts.entry(r.len()).or_insert(0usize) += 1;
        }
        let (&mode, &freq) = counts.iter().max_by_key(|(len, n)| (**n, **len)).expect("non-empty");
        if mode < 2 {
            continue;
        }
        let consistency = freq as f64 / recs.len() as f64;
        if consistency > best.1 + 1e-9 || ((consistency - best.1).abs() < 1e-9 && mode > best.2) {
            best = (d, consistency, mode);
        }
    }
    best.0
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ColType {
    Kind(Kind),
    Len(usize),
}

fn col_type(f: &str) -> ColType {
    match classify(f) {
        Kind::Number => ColType::Kind(Kind::Number),
        Kind::Date => ColType::Kind(Kind::Date),
        _ => ColType::Len(f.chars().count()),
    }
}

/// Like Python's `csv.Sniffer.has_header`: columns whose values share a
/// type (number, date) or length vote on whether the first row differs.
/// Without a vote, a first row of distinct labels not repeated below counts.
fn has_header(rows: &[Vec<String>]) -> bool {
    let Some(first) = rows.first() else { return false };
    if rows.len() < 2 {
        return false;
    }
    let n = first.len();
    let mut types: Vec<Option<Option<ColType>>> = vec![Some(None); n];
    for r in &rows[1..] {
        if r.len() != n {
            continue;
        }
        for (i, t) in types.iter_mut().enumerate() {
            let Some(cur) = t else { continue };
            if r[i].is_empty() {
                continue;
            }
            let this = col_type(&r[i]);
            match cur {
                None => *cur = Some(this),
                Some(prev) if *prev == this => {}
                Some(_) => *t = None,
            }
        }
    }
    let mut votes = 0i32;
    // One row below the first is too little to compare types or lengths.
    let types = if rows.len() >= 3 { types } else { Vec::new() };
    for (i, t) in types.iter().enumerate() {
        let Some(Some(t)) = t else { continue };
        let h = &first[i];
        match t {
            ColType::Len(len) => votes += if h.chars().count() != *len { 1 } else { -1 },
            ColType::Kind(k) => votes += if classify(h) == *k { -1 } else { 1 },
        }
    }
    if votes != 0 {
        return votes > 0;
    }
    // No column decided: a row of distinct text labels, none repeated below.
    let labels: Vec<&String> = first.iter().filter(|f| !f.is_empty()).collect();
    let distinct: std::collections::BTreeSet<&String> = labels.iter().copied().collect();
    n >= 2
        && labels.len() == n
        && distinct.len() == n
        && first
            .iter()
            .all(|f| classify(f) == Kind::Text && f.chars().count() <= 60)
        && !rows[1..]
            .iter()
            .any(|r| r.iter().enumerate().any(|(i, f)| first.get(i) == Some(f)))
}

/// Decodes a byte stream to UTF-8 as it is read.
struct DecodeReader<R> {
    inner: R,
    decoder: Decoder,
    input: Vec<u8>,
    start: usize,
    end: usize,
    eof: bool,
    done: bool,
    output: Vec<u8>,
    pos: usize,
}

impl<R: Read> DecodeReader<R> {
    fn new(inner: R, encoding: &'static Encoding) -> Self {
        Self {
            inner,
            decoder: encoding.new_decoder_with_bom_removal(),
            input: vec![0; 32 * 1024],
            start: 0,
            end: 0,
            eof: false,
            done: false,
            output: Vec::new(),
            pos: 0,
        }
    }
}

impl<R: Read> Read for DecodeReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.pos < self.output.len() {
                let n = buf.len().min(self.output.len() - self.pos);
                buf[..n].copy_from_slice(&self.output[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if self.done {
                return Ok(0);
            }
            if self.start == self.end && !self.eof {
                self.start = 0;
                self.end = self.inner.read(&mut self.input)?;
                self.eof = self.end == 0;
            }
            let src = &self.input[self.start..self.end];
            let cap = self
                .decoder
                .max_utf8_buffer_length(src.len())
                .unwrap_or(src.len() * 4 + 16)
                .max(16);
            self.output.resize(cap, 0);
            let (result, read, written, _) = self.decoder.decode_to_utf8(src, &mut self.output, self.eof);
            self.start += read;
            self.output.truncate(written);
            self.pos = 0;
            if self.eof && self.start == self.end && result == CoderResult::InputEmpty {
                self.done = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::text::tests::Collect;

    fn run_bytes(name: &str, bytes: &[u8], limit: usize) -> (Collect, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let mut c = Collect::default();
        parse_with_limit(&path, &mut c, limit).unwrap();
        let text: String = c.blocks.iter().map(|b| b.text.as_str()).collect();
        (c, text)
    }

    fn run(name: &str, s: &str) -> String {
        run_bytes(name, s.as_bytes(), usize::MAX / 2).1
    }

    #[test]
    fn header_rows_and_row_numbers() {
        let text = run(
            "sales.csv",
            "Region,Quarter,Revenue\nEMEA,Q1,\"1,234.50\"\nAPAC,Q2,99\n",
        );
        assert_eq!(
            text,
            "Row 2: Region: EMEA | Quarter: Q1 | Revenue: 1,234.50\nRow 3: Region: APAC | Quarter: Q2 | Revenue: 99\n\n"
        );
    }

    #[test]
    fn quoted_newlines_keep_excel_row_numbers() {
        let text = run(
            "notes.csv",
            "id,note,score\n1,\"first line\nsecond line\",5\n2,plain,7\n3,\"a\r\nb\",9\n",
        );
        assert!(
            text.contains("Row 2: id: 1 | note: first line second line | score: 5\n"),
            "{text}"
        );
        assert!(text.contains("Row 3: id: 2 | note: plain | score: 7\n"), "{text}");
        assert!(text.contains("Row 4: id: 3 | note: a b | score: 9\n"), "{text}");
    }

    #[test]
    fn semicolons_and_windows_1252() {
        let mut bytes = b"Name;Price;City\nCaf".to_vec();
        bytes.push(0xE9); // é in windows-1252
        bytes.extend_from_slice(b";1,5;Paris\nTh\xE9;2,5;Lyon\n");
        let (_, text) = run_bytes("prices.csv", &bytes, usize::MAX / 2);
        assert_eq!(
            text,
            "Row 2: Name: Café | Price: 1,5 | City: Paris\nRow 3: Name: Thé | Price: 2,5 | City: Lyon\n\n"
        );
    }

    #[test]
    fn utf16_with_bom_and_tabs() {
        let s = "Name\tCount\nÉcole\t3\nMünchen\t4\n";
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        let (_, text) = run_bytes("data.csv", &bytes, usize::MAX / 2);
        assert_eq!(
            text,
            "Row 2: Name: École | Count: 3\nRow 3: Name: München | Count: 4\n\n"
        );
    }

    #[test]
    fn tsv_and_headerless_files() {
        let text = run("x.tsv", "a,b\t1\nc,d\t2\n");
        assert_eq!(text, "Row 1: Col A: a,b | Col B: 1\nRow 2: Col A: c,d | Col B: 2\n\n");
        let text = run("list.csv", "alpha\nbeta\n");
        assert_eq!(text, "Row 1: alpha\nRow 2: beta\n\n");
    }

    #[test]
    fn text_only_files_still_find_their_header() {
        let text = run(
            "people.csv",
            "name,email\nAda Lovelace,ada@example.com\nBob,bob@example.org\n",
        );
        assert!(
            text.starts_with("Row 2: name: Ada Lovelace | email: ada@example.com\n"),
            "{text}"
        );
    }

    #[test]
    fn size_cap_names_the_rows_left_out() {
        let mut s = String::from("id,value\n");
        for i in 1..=500 {
            s.push_str(&format!("{i},value number {i}\n"));
        }
        let (c, text) = run_bytes("big.csv", s.as_bytes(), 4000);
        assert!(text.contains("Row 2: id: 1 | value: value number 1\n"));
        assert!(
            text.contains(" of big.csv not indexed (size limit).\n\n"),
            "{}",
            &text[text.len() - 200..]
        );
        assert!(text.contains("–501 of big.csv"));
        assert!(text.len() < 4000 + 200);
        assert!(
            c.blocks
                .iter()
                .all(|b| b.text.len() <= crate::parse::rich::TABLE_BLOCK_BYTES + 2)
        );
    }

    #[test]
    fn sniffer_prefers_consistent_splits() {
        assert_eq!(sniff_delimiter("a;b;c\n1,5;2;3\n4;5,5;6\n", false), b';');
        assert_eq!(sniff_delimiter("a|b\n1|2\n", false), b'|');
        assert_eq!(sniff_delimiter("a,b,c\n1,2,3\n", false), b',');
        assert_eq!(sniff_delimiter("just text\nmore\n", false), b',');
    }
}
