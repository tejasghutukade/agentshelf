//! `shelfdoc://localhost/<document id>`: serves a linked PDF to pdf.js with byte
//! ranges, so a multi-gigabyte file is never loaded whole into the webview.
//!
//! The URL carries only a document id. The path comes from the catalog and is
//! checked against the source it was linked through (`Engine::document_file`).

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use tauri::http::{Response, StatusCode, header};

/// Largest slice served per request; pdf.js asks for more as it needs it.
const MAX_SLICE: u64 = 8 * 1024 * 1024;
/// Without a Range header only small files are sent whole.
const MAX_WHOLE: u64 = 64 * 1024 * 1024;

/// Inclusive byte range within a file of `total` bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

/// Parse a single `bytes=a-b`, `bytes=a-` or `bytes=-n` range.
/// `Ok(None)` means no usable header; `Err` means unsatisfiable.
pub fn parse_range(header: Option<&str>, total: u64) -> Result<Option<Span>, ()> {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    if spec.contains(',') || total == 0 {
        return if total == 0 { Err(()) } else { Ok(None) };
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().map_err(|_| ())?;
            (total.saturating_sub(n), total - 1)
        }
        (a, "") => (a.parse().map_err(|_| ())?, total - 1),
        (a, b) => (
            a.parse().map_err(|_| ())?,
            b.parse::<u64>().map_err(|_| ())?.min(total - 1),
        ),
    };
    if start > end || start >= total {
        return Err(());
    }
    Ok(Some(Span {
        start,
        end: end.min(start + MAX_SLICE - 1),
    }))
}

fn base() -> tauri::http::response::Builder {
    // The page's origin (tauri://localhost) differs from this scheme's.
    Response::builder()
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "Content-Range, Content-Length, Accept-Ranges",
        )
        .header(header::ACCEPT_RANGES, "bytes")
}

pub fn error(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    base()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(message.as_bytes().to_vec())
        .expect("static response")
}

pub fn preflight() -> Response<Vec<u8>> {
    base()
        .status(StatusCode::NO_CONTENT)
        .body(Vec::new())
        .expect("static response")
}

/// Serve `path` (a PDF) honoring an optional Range header.
pub fn serve(path: &Path, range: Option<&str>) -> Response<Vec<u8>> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return error(StatusCode::NOT_FOUND, "the file is not available"),
    };
    let total = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "cannot stat the file"),
    };
    let span = match parse_range(range, total) {
        Ok(s) => s,
        Err(()) => {
            return base()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .body(Vec::new())
                .expect("static response");
        }
    };
    let (status, start, end) = match span {
        Some(s) => (StatusCode::PARTIAL_CONTENT, s.start, s.end),
        None if total <= MAX_WHOLE => (StatusCode::OK, 0, total.saturating_sub(1)),
        None => return error(StatusCode::RANGE_NOT_SATISFIABLE, "request a byte range"),
    };
    let len = if total == 0 { 0 } else { end - start + 1 };
    let mut body = vec![0u8; len as usize];
    if file
        .seek(SeekFrom::Start(start))
        .and_then(|_| file.read_exact(&mut body))
        .is_err()
    {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "cannot read the file");
    }
    let mut resp = base()
        .status(status)
        .header(header::CONTENT_TYPE, "application/pdf")
        .header(header::CONTENT_LENGTH, len);
    if status == StatusCode::PARTIAL_CONTENT {
        resp = resp.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}"));
    }
    resp.body(body).expect("valid response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ranges() {
        let r = |h: &str| parse_range(Some(h), 1000);
        assert_eq!(r("bytes=0-99"), Ok(Some(Span { start: 0, end: 99 })));
        assert_eq!(r("bytes=900-"), Ok(Some(Span { start: 900, end: 999 })));
        assert_eq!(r("bytes=-100"), Ok(Some(Span { start: 900, end: 999 })));
        assert_eq!(r("bytes=990-5000"), Ok(Some(Span { start: 990, end: 999 })));
        assert_eq!(r("bytes=1000-"), Err(()));
        assert_eq!(r("bytes=5-1"), Err(()));
        assert_eq!(r("bytes=x-y"), Err(()));
        assert_eq!(r("items=0-1"), Ok(None));
        assert_eq!(parse_range(None, 1000), Ok(None));
    }

    #[test]
    fn slices_are_capped() {
        let huge = 10 * MAX_SLICE;
        let s = parse_range(Some("bytes=0-"), huge).unwrap().unwrap();
        assert_eq!(s.end - s.start + 1, MAX_SLICE);
    }

    #[test]
    fn serves_partial_and_whole_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.pdf");
        std::fs::write(&p, b"0123456789").unwrap();
        let r = serve(&p, Some("bytes=2-4"));
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.body(), b"234");
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 2-4/10");
        let r = serve(&p, None);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.body(), b"0123456789");
        assert_eq!(serve(&p, Some("bytes=20-")).status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            serve(&dir.path().join("none.pdf"), None).status(),
            StatusCode::NOT_FOUND
        );
    }
}
