//! Cell values as the formula bar shows them: canonical numbers, ISO dates,
//! errors and booleans as Excel writes them.

use calamine::{CellErrorType, Data, DataRef, ExcelDateTime};

/// What a cell holds, for header and form detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    Number,
    Date,
    Bool,
    Error,
}

/// One non-empty cell: its 0-based column, display text and kind.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellVal {
    pub col: u32,
    pub text: String,
    pub kind: Kind,
    /// The value was a whole number (for year-like header labels).
    pub int: Option<i64>,
}

impl CellVal {
    #[cfg(test)]
    pub(crate) fn text(col: u32, text: impl Into<String>) -> Self {
        Self {
            col,
            text: text.into(),
            kind: Kind::Text,
            int: None,
        }
    }
}

/// Collapse whitespace runs (newlines in a cell, padding) to single spaces.
pub(crate) fn squash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for w in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// A number written the way Excel's formula bar does: at most 15
/// significant digits, no thousands separators, no exponent between 1e-9 and
/// 1e15, no trailing zeros (42.0 → 42, 0.1 + 0.2 → 0.3).
pub(crate) fn number(v: f64) -> String {
    if !v.is_finite() {
        return "#NUM!".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    // 15 significant digits: d.dddddddddddddde±x
    let sci = format!("{:.14e}", v);
    let (mantissa, exp) = sci.split_once('e').expect("exponent");
    let exp: i32 = exp.parse().expect("exponent digits");
    let neg = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let sign = if neg { "-" } else { "" };
    let abs = v.abs();
    if !(1e-9..1e15).contains(&abs) {
        let (head, tail) = digits.split_at(1);
        let frac = if tail.is_empty() {
            String::new()
        } else {
            format!(".{tail}")
        };
        let esign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{head}{frac}E{esign}{:02}", exp.abs());
    }
    let n = digits.len() as i32;
    let body = if exp >= 0 {
        let int_len = exp + 1;
        if n <= int_len {
            format!("{digits}{}", "0".repeat((int_len - n) as usize))
        } else {
            let (a, b) = digits.split_at(int_len as usize);
            format!("{a}.{b}")
        }
    } else {
        format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
    };
    format!("{sign}{body}")
}

/// The first section of a number format, with quoted text, escapes and
/// bracketed parts (colours, conditions, locale) removed.
fn format_tokens(code: &str) -> String {
    let mut out = String::new();
    let mut chars = code.chars();
    let mut quoted = false;
    let mut bracket = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {}
            '[' => bracket = true,
            ']' => bracket = false,
            _ if bracket => {}
            '\\' | '_' | '*' => {
                chars.next();
            }
            ';' => break,
            c => out.push(c),
        }
    }
    out
}

/// A number with its xlsx number format applied where it changes what the
/// value means: percentages (×100 with "%") and all-zero formats like
/// "00000" (zero-padded codes). Currency, separators and decimals are
/// formatting only and are dropped.
pub(crate) fn formatted_number(v: f64, format_code: Option<&str>) -> String {
    if let Some(code) = format_code {
        let t = format_tokens(code);
        if t.contains('%') {
            return format!("{}%", number(v * 100.0));
        }
        let t = t.trim();
        if t.len() >= 2 && t.bytes().all(|b| b == b'0') && v.fract() == 0.0 && (0.0..1e15).contains(&v) {
            return format!("{:0width$}", v as i64, width = t.len());
        }
    }
    number(v)
}

/// An Excel date/time: `2024-03-31`, with ` 14:30` / ` 14:30:05` when the
/// time isn't midnight; a time alone for values below one day; a duration
/// as `[h]:mm:ss`.
pub(crate) fn datetime(dt: &ExcelDateTime) -> String {
    if dt.is_duration() {
        return duration(dt.as_f64());
    }
    let (y, mo, d, h, mi, s, ms) = dt.to_ymd_hms_milli();
    let v = dt.as_f64();
    let time = if s > 0 || ms > 0 {
        format!("{h:02}:{mi:02}:{s:02}")
    } else {
        format!("{h:02}:{mi:02}")
    };
    if (0.0..1.0).contains(&v) {
        return time;
    }
    let date = format!("{y:04}-{mo:02}-{d:02}");
    if h == 0 && mi == 0 && s == 0 && ms == 0 {
        date
    } else {
        format!("{date} {time}")
    }
}

/// Days as `[h]:mm:ss` (27:30:00).
fn duration(days: f64) -> String {
    let total = (days * 86400.0).round() as i64;
    let sign = if total < 0 { "-" } else { "" };
    let t = total.abs();
    format!("{sign}{}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60)
}

/// ISO date/time text from ODS: `2024-03-31T00:00:00` → `2024-03-31`.
fn iso(s: &str) -> String {
    let s = s.strip_suffix("T00:00:00").unwrap_or(s);
    s.replacen('T', " ", 1)
}

fn whole(v: f64) -> Option<i64> {
    (v.fract() == 0.0 && v.abs() < 1e15).then_some(v as i64)
}

fn build(col: u32, text: String, kind: Kind, int: Option<i64>) -> Option<CellVal> {
    (!text.is_empty()).then_some(CellVal { col, text, kind, int })
}

fn string(col: u32, s: &str) -> Option<CellVal> {
    build(col, squash(s), Kind::Text, None)
}

fn float(col: u32, f: f64, format_code: Option<&str>) -> Option<CellVal> {
    build(col, formatted_number(f, format_code), Kind::Number, whole(f))
}

fn error(col: u32, e: &CellErrorType) -> Option<CellVal> {
    build(col, e.to_string(), Kind::Error, None)
}

fn boolean(col: u32, b: bool) -> Option<CellVal> {
    build(col, if b { "TRUE" } else { "FALSE" }.into(), Kind::Bool, None)
}

/// A streamed cell (xlsx/xlsb) with its number format code, if known.
pub(crate) fn from_ref(col: u32, d: &DataRef<'_>, format_code: Option<&str>) -> Option<CellVal> {
    match d {
        DataRef::Empty => None,
        DataRef::String(s) => string(col, s),
        DataRef::SharedString(s) => string(col, s),
        DataRef::Int(i) => float(col, *i as f64, format_code),
        DataRef::Float(f) => float(col, *f, format_code),
        DataRef::Bool(b) => boolean(col, *b),
        DataRef::DateTime(dt) => build(col, datetime(dt), Kind::Date, None),
        DataRef::DateTimeIso(s) => build(col, iso(s), Kind::Date, None),
        DataRef::DurationIso(s) => build(col, s.clone(), Kind::Date, None),
        DataRef::Error(e) => error(col, e),
    }
}

/// A cell from a whole-sheet range (xls/ods).
pub(crate) fn from_data(col: u32, d: &Data) -> Option<CellVal> {
    match d {
        Data::Empty => None,
        Data::String(s) => string(col, s),
        Data::Int(i) => float(col, *i as f64, None),
        Data::Float(f) => float(col, *f, None),
        Data::Bool(b) => boolean(col, *b),
        Data::DateTime(dt) => build(col, datetime(dt), Kind::Date, None),
        Data::DateTimeIso(s) => build(col, iso(s), Kind::Date, None),
        Data::DurationIso(s) => build(col, s.clone(), Kind::Date, None),
        Data::Error(e) => error(col, e),
    }
}

/// Kind of a CSV field (its text is kept byte for byte).
pub(crate) fn classify(s: &str) -> Kind {
    let t = s.trim();
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
        return Kind::Bool;
    }
    let num = t
        .trim_start_matches(['-', '+', '$', '€', '£'])
        .trim_end_matches('%')
        .replace(',', "");
    if !num.is_empty() && num.parse::<f64>().is_ok() && num.bytes().any(|b| b.is_ascii_digit()) {
        return Kind::Number;
    }
    let b = t.as_bytes();
    let date_like = b.len() >= 8
        && b.len() <= 25
        && b[0].is_ascii_digit()
        && t.chars().all(|c| c.is_ascii_digit() || "-/.: T".contains(c))
        && t.chars().filter(|c| "-/.".contains(*c)).count() >= 2;
    if date_like {
        return Kind::Date;
    }
    Kind::Text
}

#[cfg(test)]
mod tests {
    use super::*;
    use calamine::ExcelDateTimeType;

    #[test]
    fn numbers_are_canonical() {
        assert_eq!(number(0.1 + 0.2), "0.3");
        assert_eq!(number(42.0), "42");
        assert_eq!(number(-1234.5), "-1234.5");
        assert_eq!(number(1234567.891), "1234567.891");
        assert_eq!(number(0.000123), "0.000123");
        assert_eq!(number(1e15), "1E+15");
        assert_eq!(number(123456789012345.0), "123456789012345");
        assert_eq!(number(1.5e-10), "1.5E-10");
        assert_eq!(number(2.0 / 3.0), "0.666666666666667");
        assert_eq!(number(100.0), "100");
        assert_eq!(number(0.0), "0");
    }

    #[test]
    fn formats_that_change_meaning_are_applied() {
        assert_eq!(formatted_number(0.125, Some("0.0%")), "12.5%");
        assert_eq!(formatted_number(0.08, Some("0%")), "8%");
        assert_eq!(formatted_number(123.0, Some("00000")), "00123");
        assert_eq!(formatted_number(1234.5, Some("\"$\"#,##0.00")), "1234.5");
        assert_eq!(formatted_number(1234.5, Some("[Red]#,##0.00;(#,##0.00)")), "1234.5");
        assert_eq!(formatted_number(5.0, Some("0\"%\"")), "5");
        assert_eq!(formatted_number(5.0, Some("General")), "5");
    }

    #[test]
    fn dates_times_and_durations() {
        let d = |v: f64, is_1904: bool| datetime(&ExcelDateTime::new(v, ExcelDateTimeType::DateTime, is_1904));
        assert_eq!(d(45382.0, false), "2024-03-31");
        assert_eq!(d(45382.0 - 1462.0, true), "2024-03-31");
        assert_eq!(d(45382.5, false), "2024-03-31 12:00");
        assert_eq!(d(0.75, false), "18:00");
        let dur = datetime(&ExcelDateTime::new(27.5 / 24.0, ExcelDateTimeType::TimeDelta, false));
        assert_eq!(dur, "27:30:00");
        assert_eq!(iso("2024-03-31T00:00:00"), "2024-03-31");
        assert_eq!(iso("2024-03-31T10:15:00"), "2024-03-31 10:15:00");
    }

    #[test]
    fn csv_fields_are_classified() {
        assert_eq!(classify("1,234.50"), Kind::Number);
        assert_eq!(classify("-12%"), Kind::Number);
        assert_eq!(classify("2024-03-31"), Kind::Date);
        assert_eq!(classify("31/03/2024"), Kind::Date);
        assert_eq!(classify("EMEA"), Kind::Text);
        assert_eq!(classify("TRUE"), Kind::Bool);
        assert_eq!(classify("-"), Kind::Text);
    }
}
