//! Character encoding of a web page, in the WHATWG order: byte order mark,
//! then a `<meta>` declaration in the first 1024 bytes, then UTF-8 when the
//! bytes are valid UTF-8, else windows-1252.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, X_USER_DEFINED};

/// How many bytes the `<meta>` prescan looks at.
const PRESCAN_BYTES: usize = 1024;

/// Decode `bytes` as the page's encoding.
pub(super) fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((enc, bom)) = Encoding::for_bom(bytes) {
        return enc.decode_without_bom_handling(&bytes[bom..]).0;
    }
    let utf8 = std::str::from_utf8(bytes).ok();
    let enc = match prescan(&bytes[..bytes.len().min(PRESCAN_BYTES)]) {
        // A legacy declaration on a file that is in fact UTF-8 (an editor
        // re-saved it): trust the bytes.
        Some(enc) if enc != UTF_8 && utf8.is_some_and(|s| !s.is_ascii()) => UTF_8,
        Some(enc) => enc,
        None if utf8.is_some() => UTF_8,
        None => WINDOWS_1252,
    };
    if enc == UTF_8
        && let Some(s) = utf8
    {
        return Cow::Borrowed(s);
    }
    enc.decode_without_bom_handling(bytes).0
}

/// The encoding a `<meta charset>` or `<meta http-equiv=content-type>` in
/// `head` declares (simplified WHATWG prescan).
pub(super) fn prescan(head: &[u8]) -> Option<&'static Encoding> {
    let mut i = 0;
    while i < head.len() {
        let rest = &head[i..];
        if rest.starts_with(b"<!--") {
            i += find(rest, b"-->").map_or(rest.len(), |p| p + 3);
        } else if starts_with_ci(rest, b"<meta") && rest.get(5).is_some_and(|&b| is_space(b) || b == b'/') {
            let (enc, used) = meta(&rest[5..]);
            if let Some(enc) = enc {
                return Some(enc);
            }
            i += 5 + used;
        } else if rest.len() > 1 && rest[0] == b'<' && (rest[1].is_ascii_alphabetic() || b"/!?".contains(&rest[1])) {
            i += find(rest, b">").map_or(rest.len(), |p| p + 1);
        } else {
            i += 1;
        }
    }
    None
}

/// Read a meta tag's attributes; returns the declared encoding and the bytes used.
fn meta(s: &[u8]) -> (Option<&'static Encoding>, usize) {
    let mut i = 0;
    let (mut charset, mut content, mut pragma) = (None, None, false);
    while let Some((name, value, next)) = attribute(s, i) {
        i = next;
        match name.as_str() {
            "charset" if charset.is_none() => charset = Some(value),
            "content" if content.is_none() => content = Some(value),
            "http-equiv" => pragma |= value.eq_ignore_ascii_case("content-type"),
            _ => {}
        }
    }
    let label = charset.or_else(|| {
        if pragma {
            content.as_deref().and_then(charset_in_content).map(str::to_string)
        } else {
            None
        }
    });
    let enc = label.and_then(|l| Encoding::for_label(l.trim().as_bytes())).map(|enc| {
        if enc == UTF_16BE || enc == UTF_16LE {
            UTF_8
        } else if enc == X_USER_DEFINED {
            WINDOWS_1252
        } else {
            enc
        }
    });
    (enc, i)
}

/// One `name=value` attribute starting at or after `i`: lowercased name,
/// value and the position after it. None at the end of the tag.
fn attribute(s: &[u8], mut i: usize) -> Option<(String, String, usize)> {
    while i < s.len() && (is_space(s[i]) || s[i] == b'/') {
        i += 1;
    }
    if i >= s.len() || s[i] == b'>' {
        return None;
    }
    let start = i;
    while i < s.len() && !is_space(s[i]) && !b"=>/".contains(&s[i]) {
        i += 1;
    }
    let name = String::from_utf8_lossy(&s[start..i]).to_ascii_lowercase();
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    if s.get(i) != Some(&b'=') {
        return Some((name, String::new(), i.max(start + 1)));
    }
    i += 1;
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    let value = match s.get(i) {
        Some(&q) if q == b'"' || q == b'\'' => {
            let end = s[i + 1..].iter().position(|&b| b == q).map_or(s.len(), |p| i + 1 + p);
            let v = &s[(i + 1).min(end)..end];
            i = (end + 1).min(s.len());
            v
        }
        _ => {
            let start = i;
            while i < s.len() && !is_space(s[i]) && s[i] != b'>' {
                i += 1;
            }
            &s[start..i]
        }
    };
    Some((name, String::from_utf8_lossy(value).into_owned(), i))
}

/// `text/html; charset=windows-1252` → `windows-1252`.
fn charset_in_content(content: &str) -> Option<&str> {
    let lower = content.to_ascii_lowercase();
    let at = lower.find("charset")? + "charset".len();
    let rest = content[at..].trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let value = match rest.chars().next()? {
        q @ ('"' | '\'') => rest[1..].split(q).next()?,
        _ => rest.split(|c: char| c.is_ascii_whitespace() || c == ';').next()?,
    };
    (!value.is_empty()).then_some(value)
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

fn starts_with_ci(s: &[u8], prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn find(s: &[u8], needle: &[u8]) -> Option<usize> {
    s.windows(needle.len()).position(|w| w == needle)
}
