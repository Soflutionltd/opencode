//! HTTP conditional requests and single-range delivery. Payloads stay in the streams.
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    kind: Kind,
    size: u64,
    etag: String,
    modified: Option<i64>,
    if_none_match: Option<String>,
    if_modified_since: Option<i64>,
    range: Option<String>,
    if_range: Option<String>,
    if_range_date: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    File,
    Blob,
    Media,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(untagged)]
pub enum Plan {
    Unchanged {
        status: u16,
    },
    Rejected {
        status: u16,
        content_range: String,
    },
    Body {
        status: u16,
        offset: u64,
        length: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_range: Option<String>,
    },
}

fn whitespace(c: char) -> bool {
    c == '\u{feff}' || c.is_whitespace() && c != '\u{85}'
}

fn weak(tag: &str) -> &str {
    let tag = tag.trim_matches(whitespace);
    tag.strip_prefix("W/")
        .or_else(|| tag.strip_prefix("w/"))
        .unwrap_or(tag)
}

impl Request {
    pub fn media(size: u64, etag: String, if_none_match: Option<String>) -> Self {
        Self {
            kind: Kind::Media,
            size,
            etag,
            if_none_match,
            modified: None,
            if_modified_since: None,
            range: None,
            if_range: None,
            if_range_date: None,
        }
    }
    pub fn blob(
        size: u64,
        etag: String,
        if_none_match: Option<String>,
        range: Option<String>,
        if_range: Option<String>,
    ) -> Self {
        Self {
            kind: Kind::Blob,
            range,
            if_range,
            ..Self::media(size, etag, if_none_match)
        }
    }

    /// A file that may change. Dates are in milliseconds.
    pub fn file(
        size: u64,
        etag: String,
        modified: Option<i64>,
        if_none_match: Option<String>,
        if_modified_since: Option<i64>,
    ) -> Self {
        Self {
            kind: Kind::File,
            modified,
            if_modified_since,
            ..Self::media(size, etag, if_none_match)
        }
    }

    /// The same request for only a part.
    pub fn ranged(
        self,
        range: Option<String>,
        if_range: Option<String>,
        if_range_date: Option<i64>,
    ) -> Self {
        Self {
            range,
            if_range,
            if_range_date,
            ..self
        }
    }

    pub fn plan(&self) -> Plan {
        let unchanged = match &self.if_none_match {
            Some(tags) => tags
                .split(',')
                .any(|tag| tag.trim_matches(whitespace) == "*" || weak(tag) == weak(&self.etag)),
            None => {
                matches!(self.kind, Kind::File)
                    && self
                        .modified
                        .zip(self.if_modified_since)
                        .is_some_and(|(mtime, since)| mtime <= since)
            }
        };
        if unchanged {
            return Plan::Unchanged { status: 304 };
        }
        if let Some(header) = &self.range
            && !matches!(self.kind, Kind::Media)
            && self.matches_range()
            && let Some(partial) = partial(header, self.size)
        {
            return partial;
        }
        Plan::Body {
            status: 200,
            offset: 0,
            length: self.size,
            content_range: None,
        }
    }

    fn matches_range(&self) -> bool {
        let Some(value) = &self.if_range else {
            return true;
        };
        if matches!(self.kind, Kind::Blob) {
            return value.trim_matches(whitespace) == self.etag;
        }
        if weak(value).starts_with('"') {
            return weak(value) == weak(&self.etag);
        }
        self.modified.is_some() && self.if_range_date == self.modified
    }
}

// Invalid range syntax means return the entire body. An impossible interval
// with valid syntax is instead a 416, including suffixes on empty resources.
fn partial(header: &str, size: u64) -> Option<Plan> {
    let (unit, bytes) = header.trim_matches(whitespace).split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = bytes.split_once('-')?;
    let start = start.trim_matches(whitespace);
    let end = end.trim_matches(whitespace);
    if start.is_empty() && end.is_empty()
        || !start.bytes().chain(end.bytes()).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let invalid = || Plan::Rejected {
        status: 416,
        content_range: format!("bytes */{size}"),
    };
    if size == 0 {
        return Some(invalid());
    }
    // An arbitrarily large decimal is still a valid number outside the body.
    let number = |raw: &str| raw.parse::<u64>().unwrap_or(u64::MAX);
    let (offset, last) = if start.is_empty() {
        (size.saturating_sub(number(end)), size - 1)
    } else {
        (
            number(start),
            if end.is_empty() {
                size - 1
            } else {
                number(end).min(size - 1)
            },
        )
    };
    if offset > last {
        return Some(invalid());
    }
    Some(Plan::Body {
        status: 206,
        offset,
        length: last - offset + 1,
        content_range: Some(format!("bytes {offset}-{last}/{size}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn distinguishes_invalid_syntax_from_unsatisfiable_requests() {
        for header in [
            "items=2-",
            "bytes=1-2,3-4",
            "bytes=-",
            "bytes=1-2-3",
            "bytes=1 2-3",
        ] {
            assert_eq!(partial(header, 5), None);
        }
        for header in [
            "bytes=-0",
            "bytes=5-",
            "bytes=9-3",
            "bytes=99999999999999999999999-",
        ] {
            assert!(matches!(
                partial(header, 5),
                Some(Plan::Rejected { status: 416, .. })
            ));
        }
        assert!(matches!(
            partial("bytes=-1", 0),
            Some(Plan::Rejected { status: 416, .. })
        ));
        assert_eq!(
            partial("  Bytes= - 2", 5),
            Some(Plan::Body {
                status: 206,
                offset: 3,
                length: 2,
                content_range: Some("bytes 3-4/5".into())
            })
        );
    }

    #[test]
    fn immutable_blobs_require_strong_range_validators() {
        let mut request:Request=serde_json::from_value(json!({"kind":"blob","etag":"\"abc\"","size":10,"range":"bytes=2-","ifRange":"W/\"abc\""})).unwrap();
        assert!(matches!(request.plan(), Plan::Body { status: 200, .. }));
        request.kind = Kind::File;
        assert!(matches!(request.plan(), Plan::Body { status: 206, .. }));
        request.if_none_match = Some(" \"xyz\", w/\"abc\"".into());
        assert_eq!(request.plan(), Plan::Unchanged { status: 304 });
        request.if_none_match = Some("\"other\"".into());
        request.modified = Some(1);
        request.if_modified_since = Some(5);
        assert!(matches!(request.plan(), Plan::Body { status: 206, .. }));
        request.if_none_match = None;
        assert_eq!(request.plan(), Plan::Unchanged { status: 304 });
    }
}
