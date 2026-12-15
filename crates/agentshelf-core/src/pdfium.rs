//! Locating and binding the PDFium shared library.
//!
//! Search order: `AGENTSHELF_PDFIUM_LIB` (a file or a directory), next to the
//! running executable (and the macOS bundle's Frameworks/Resources folders),
//! the development copy fetched by `scripts/fetch-pdfium.sh`, then the system
//! library path. PDFium is bound once per process.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pdfium_render::prelude::{PdfDocument, Pdfium, PdfiumError, PdfiumInternalError};

use crate::error::{Error, Result};

static PDFIUM: OnceLock<std::result::Result<Pdfium, String>> = OnceLock::new();

/// The process-wide PDFium instance, bound on first use.
pub fn get() -> Result<&'static Pdfium> {
    PDFIUM
        .get_or_init(bind)
        .as_ref()
        .map_err(|message| Error::PdfiumUnavailable(message.clone()))
}

/// Whether PDFium can be loaded (for status screens and tests).
pub fn available() -> bool {
    get().is_ok()
}

fn bind() -> std::result::Result<Pdfium, String> {
    let mut tried = Vec::new();
    for candidate in candidates() {
        if candidate.is_file() {
            match Pdfium::bind_to_library(&candidate) {
                Ok(bindings) => {
                    tracing::debug!(path = %candidate.display(), "bound PDFium");
                    return Ok(Pdfium::new(bindings));
                }
                Err(e) => tried.push(format!("{} ({e})", candidate.display())),
            }
        }
    }
    match Pdfium::bind_to_system_library() {
        Ok(bindings) => Ok(Pdfium::new(bindings)),
        Err(e) => {
            tried.push(format!("system library ({e})"));
            Err(format!(
                "PDFium library not found. Run scripts/fetch-pdfium.sh or set AGENTSHELF_PDFIUM_LIB. Tried: {}",
                tried.join("; ")
            ))
        }
    }
}

fn library_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "pdfium.dll"
    } else if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else {
        "libpdfium.so"
    }
}

fn dev_platform_dir() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("windows", "x86_64") => Some("win-x64"),
        _ => None,
    }
}

fn candidates() -> Vec<PathBuf> {
    let name = library_name();
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os("AGENTSHELF_PDFIUM_LIB") {
        let p = PathBuf::from(p);
        out.push(if p.is_dir() { p.join(name) } else { p });
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        out.push(dir.join(name));
        out.push(dir.join("../Frameworks").join(name));
        out.push(dir.join("../Resources").join(name));
    }
    if let Some(platform) = dev_platform_dir() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        out.push(workspace.join("vendor/pdfium").join(platform).join(name));
    }
    out
}

/// Open a PDF, repairing a damaged cross-reference table if PDFium can't.
///
/// Truncated downloads are common: the objects are all there but the file
/// stops inside its final cross-reference table, so there is no trailer and
/// PDFium gives up. [`repair`] rebuilds the table by scanning for objects.
pub fn open(path: &Path) -> std::result::Result<PdfDocument<'static>, PdfiumError> {
    let pdfium = get().map_err(|_| PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::Unknown))?;
    let first = match pdfium.load_pdf_from_file(path, None) {
        Ok(doc) => return Ok(doc),
        Err(e) => e,
    };
    if !matches!(
        first,
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::FormatError)
    ) {
        return Err(first);
    }
    let small_enough = std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_REPAIR_BYTES);
    let repaired = small_enough
        .then(|| std::fs::read(path).ok())
        .flatten()
        .and_then(|bytes| repair(&bytes));
    match repaired {
        Some(bytes) => match pdfium.load_pdf_from_byte_vec(bytes, None) {
            Ok(doc) => {
                tracing::warn!(path = %path.display(), "opened a damaged PDF by rebuilding its cross-reference table");
                Ok(doc)
            }
            Err(_) => Err(first),
        },
        None => Err(first),
    }
}

/// Repair reads the whole file into memory; skip it for very large files.
const MAX_REPAIR_BYTES: u64 = 1 << 30;

static OBJ: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
    regex::bytes::Regex::new(r"(?-u)(?:^|[^0-9])([0-9]{1,10})[ \t\r\n]+([0-9]{1,5})[ \t\r\n]+obj\b")
        .expect("valid regex")
});
static CATALOG: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
    regex::bytes::Regex::new(
        r"(?-u)^[0-9]+[ \t\r\n]+[0-9]+[ \t\r\n]+obj[ \t\r\n]*<<(?s:.){0,400}?/Type[ \t\r\n]*/Catalog\b",
    )
    .expect("valid regex")
});

/// Rebuild a classic cross-reference table and trailer for a PDF whose own
/// are missing or broken. Everything after the last `xref` keyword (the broken
/// table) is dropped. Returns `None` when no document catalog can be found
/// (e.g. it sits in a compressed object stream) or the file is encrypted.
pub fn repair(data: &[u8]) -> Option<Vec<u8>> {
    if data.windows(8).any(|w| w == b"/Encrypt") {
        return None;
    }
    // The last `xref` keyword at the start of a line (not `startxref`).
    let body_end = data
        .windows(5)
        .rposition(|w| (w[0] == b'\n' || w[0] == b'\r') && &w[1..] == b"xref")
        .map(|i| i + 1)
        .unwrap_or(data.len());
    let body = &data[..body_end];

    // Later definitions (incremental updates) replace earlier ones.
    let mut objects: std::collections::BTreeMap<u32, (usize, u32)> = std::collections::BTreeMap::new();
    for c in OBJ.captures_iter(body) {
        let num = c.get(1)?;
        let parse = |m: regex::bytes::Match<'_>| std::str::from_utf8(m.as_bytes()).ok()?.parse::<u32>().ok();
        if let (Some(n), Some(g)) = (parse(num), c.get(2).and_then(parse)) {
            objects.insert(n, (num.start(), g));
        }
    }
    let root = objects
        .iter()
        .rev()
        .find(|(_, (offset, _))| CATALOG.is_match(&body[*offset..]))
        .map(|(n, _)| *n)?;
    let size = objects.keys().next_back()? + 1;

    let mut out = body.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    let xref_at = out.len();
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f\r\n").as_bytes());
    for n in 1..size {
        match objects.get(&n) {
            Some((offset, generation)) => {
                out.extend_from_slice(format!("{offset:010} {generation:05} n\r\n").as_bytes())
            }
            None => out.extend_from_slice(b"0000000000 65535 f\r\n"),
        }
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root {root} 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes(),
    );
    Some(out)
}
