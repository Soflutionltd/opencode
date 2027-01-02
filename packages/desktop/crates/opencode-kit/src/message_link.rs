//! Stable transcript addresses. Neither the row index nor the displayed text identifies a message.
pub const SCHEMES: &[&str] = &[
    "opencode-rune",
    "opencode",
    "rune",
    "soflution-opencode-live",
];

pub fn address(session: &str, message: Option<&str>) -> String {
    let scheme = option_env!("OPENCODE_RUNE_URL_SCHEME")
        .filter(|s| SCHEMES.contains(s))
        .unwrap_or("soflution-opencode-live");
    let mut url = format!("{scheme}://session/{session}");
    if let Some(id) = message {
        url.push_str("?message=");
        url.push_str(id);
    }
    url
}

/// Length of the embedded identifier, excluding sentence punctuation.
pub fn id_length(text: &str) -> usize {
    let len = text
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        .count();
    text[..len].trim_end_matches('.').len()
}

/// Byte offsets after the session id and after its optional message suffix.
pub fn reference_ends(text: &str, start: usize) -> (usize, usize) {
    let id_end = start + 4 + id_length(&text[start + 4..]);
    let suffix = "?message=msg_";
    let length = text[id_end..].strip_prefix(suffix).map_or(0, id_length);
    let end = if length == 0 {
        id_end
    } else {
        id_end + suffix.len() + length
    };
    (id_end, end)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub session: String,
    pub message: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Landing {
    Row(usize),
    LoadOlder,
    Missing,
}

/// A partial page is never evidence that a message was removed.
pub fn locate<'a>(ids: impl Iterator<Item = &'a str>, message: &str, older: bool) -> Landing {
    match ids.enumerate().find(|(_, id)| *id == message) {
        Some((index, _)) => Landing::Row(index),
        None if older => Landing::LoadOlder,
        None => Landing::Missing,
    }
}

fn valid(id: &str, prefix: &str) -> bool {
    id.len() <= 256
        && !id.contains("..")
        && id.strip_prefix(prefix).is_some_and(|tail| {
            !tail.is_empty()
                && tail
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

pub fn parts<'a>(url: &'a str, schemes: &[&str]) -> Option<(&'a str, Option<&'a str>)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    if !schemes.iter().any(|s| scheme.eq_ignore_ascii_case(s)) {
        return None;
    }
    let (host, rest) = rest.split('#').next()?.split_once('/')?;
    let (id, query) = rest.split_once('?').unwrap_or((rest, ""));
    // A project of Arc is opened by the same links.
    let project = valid(id, "bnd_") && query.is_empty();
    if !host.eq_ignore_ascii_case("session") || !(valid(id, "ses") || project) {
        return None;
    }
    let mut messages = query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("message="));
    let message = messages.next();
    if messages.next().is_some() || message.is_some_and(|m| !valid(m, "msg")) {
        return None;
    }
    Some((id, message))
}

impl Destination {
    pub fn from_ids(session: &str, message: &str) -> Option<Self> {
        (valid(session, "ses") && valid(message, "msg")).then(|| Self {
            session: session.to_owned(),
            message: Some(message.to_owned()),
        })
    }

    pub fn parse(url: &str, schemes: &[&str]) -> Option<Self> {
        let (session, message) = parts(url, schemes)?;
        Some(Self {
            session: session.to_owned(),
            message: message.map(str::to_owned),
        })
    }
}
