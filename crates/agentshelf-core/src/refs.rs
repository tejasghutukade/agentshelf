//! `shelf://` references: stable, resolvable pointers to a span of a document.
//!
//! Format: `shelf://<collection>/<document>[/p<page>]#<start>-<end>`, where
//! start/end are UTF-8 byte offsets into the document's extracted text and the
//! optional page is the page the span starts on (PDF only).

use std::fmt;
use std::str::FromStr;

use crate::error::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ref {
    pub collection_id: i64,
    pub document_id: i64,
    pub page: Option<u32>,
    pub start: u64,
    pub end: u64,
}

impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "shelf://{}/{}", self.collection_id, self.document_id)?;
        if let Some(p) = self.page {
            write!(f, "/p{p}")?;
        }
        write!(f, "#{}-{}", self.start, self.end)
    }
}

impl FromStr for Ref {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || Error::InvalidInput(format!("not a agentshelf reference: {s}"));
        let rest = s.trim().strip_prefix("shelf://").ok_or_else(bad)?;
        let (path, span) = rest.split_once('#').ok_or_else(bad)?;
        let mut parts = path.split('/');
        let collection_id = parts.next().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
        let document_id = parts.next().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
        let page = match parts.next() {
            Some(p) => Some(p.strip_prefix('p').and_then(|n| n.parse().ok()).ok_or_else(bad)?),
            None => None,
        };
        if parts.next().is_some() {
            return Err(bad());
        }
        let (start, end) = span.split_once('-').ok_or_else(bad)?;
        let start: u64 = start.parse().map_err(|_| bad())?;
        let end: u64 = end.parse().map_err(|_| bad())?;
        if end < start {
            return Err(bad());
        }
        Ok(Ref {
            collection_id,
            document_id,
            page,
            start,
            end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for r in [
            Ref {
                collection_id: 1,
                document_id: 42,
                page: Some(212),
                start: 1834,
                end: 2201,
            },
            Ref {
                collection_id: 3,
                document_id: 7,
                page: None,
                start: 0,
                end: 10,
            },
        ] {
            assert_eq!(r.to_string().parse::<Ref>().unwrap(), r);
        }
        assert_eq!(
            Ref {
                collection_id: 1,
                document_id: 42,
                page: Some(212),
                start: 1834,
                end: 2201
            }
            .to_string(),
            "shelf://1/42/p212#1834-2201"
        );
    }

    #[test]
    fn rejects_garbage() {
        for s in [
            "",
            "http://x",
            "shelf://1#0-1",
            "shelf://a/b#0-1",
            "shelf://1/2/x9#0-1",
            "shelf://1/2#5-1",
            "shelf://1/2/p1/z#0-1",
        ] {
            assert!(s.parse::<Ref>().is_err(), "{s}");
        }
    }
}
