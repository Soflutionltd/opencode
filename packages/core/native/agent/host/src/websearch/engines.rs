//! The services that search, as `packages/core/src/plugin/websearch/` describes them.
use super::{Fault, Hit};
use opencode_ai::Secret;
use reqwest::{Client, RequestBuilder, Response, header};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    num::NonZeroU16,
    sync::LazyLock,
    time::{Duration, SystemTime},
};
use url::Url;

const PATIENCE: Duration = Duration::from_secs(25);
/// The most an answer can take, in bytes.
const SIZE: usize = 256 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The one that cannot be used without an account.
pub const NEEDS_KEY: &str = "perplexity";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Engine {
    Exa,
    Firecrawl,
    Parallel,
    Perplexity,
    Tavily,
    TinyFish,
}

static HTTP: LazyLock<Option<Client>> = LazyLock::new(|| {
    let agent = concat!("opencode/arccode/", env!("CARGO_PKG_VERSION"), "/arccode");
    let http = Client::builder().user_agent(agent).timeout(PATIENCE);
    http.gzip(true).build().ok()
});

impl Engine {
    pub const ALL: [Self; 6] = [
        Self::Exa,
        Self::Firecrawl,
        Self::Parallel,
        Self::Perplexity,
        Self::Tavily,
        Self::TinyFish,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Exa => "exa",
            Self::Firecrawl => "firecrawl",
            Self::Parallel => "parallel",
            Self::Perplexity => NEEDS_KEY,
            Self::Tavily => "tavily",
            Self::TinyFish => "tinyfish",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Exa => "Exa",
            Self::Firecrawl => "Firecrawl",
            Self::Parallel => "Parallel",
            Self::Perplexity => "Perplexity",
            Self::Tavily => "Tavily",
            Self::TinyFish => "TinyFish",
        }
    }

    pub fn variable(self) -> &'static str {
        match self {
            Self::Exa => "EXA_API_KEY",
            Self::Firecrawl => "FIRECRAWL_API_KEY",
            Self::Parallel => "PARALLEL_API_KEY",
            Self::Perplexity => "PERPLEXITY_API_KEY",
            Self::Tavily => "TAVILY_API_KEY",
            Self::TinyFish => "TINYFISH_API_KEY",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|own| own.id() == id)
    }

    pub fn needs_key(self) -> bool {
        self.id() == NEEDS_KEY
    }

    fn address(self, port: Option<NonZeroU16>) -> String {
        if let Some(port) = port {
            return format!("http://127.0.0.1:{port}/{}", self.id());
        }
        let known = match self {
            Self::Exa => "https://mcp.exa.ai/mcp",
            Self::Firecrawl => "https://mcp.firecrawl.dev/v2/mcp",
            Self::Parallel => "https://search.parallel.ai/mcp",
            Self::Perplexity => "https://api.perplexity.ai/search",
            Self::Tavily => "https://api.tavily.com/search",
            Self::TinyFish => "https://agent.tinyfish.ai/mcp",
        };
        known.into()
    }

    pub async fn search(
        self,
        port: Option<NonZeroU16>,
        key: Option<&Secret>,
        query: &str,
    ) -> Result<Vec<Hit>, Fault> {
        let http = HTTP.as_ref().ok_or(Fault::Other)?;
        let key = key.map(Secret::expose);
        let mut address = Url::parse(&self.address(port)).map_err(|_| Fault::Other)?;
        if let (Self::Exa, Some(key)) = (self, key) {
            address.query_pairs_mut().append_pair("exaApiKey", key);
        }
        let post = || {
            let request = http.post(address.clone());
            match (self, key) {
                (Self::Exa, _) => request,
                (Self::TinyFish, Some(key)) => request.header("X-API-Key", key),
                (Self::TinyFish, None) => request.header("X-TinyFish-Access-Mode", "keyless"),
                (Self::Tavily, None) => request.header("X-Tavily-Access-Mode", "keyless"),
                (_, Some(key)) => request.bearer_auth(key),
                (_, None) => request,
            }
        };
        let work = async {
            match self {
                Self::Exa => {
                    let input = json!({"query":query,"numResults":8});
                    let given = call(post(), "web_search_exa", input).await?;
                    Ok(given.map_or_else(Vec::new, |own| exa(&text(&own))))
                }
                Self::Firecrawl => {
                    let input = json!({"query":query,"limit":8});
                    let given = call(post(), "firecrawl_search", input).await?;
                    // An answer of another shape counts as no result.
                    let found = given.and_then(|own| listed(&parsed(&own)["data"]["web"]));
                    Ok(hits(found, "description"))
                }
                Self::Parallel => {
                    let input = json!({"objective":query,"search_queries":[query]});
                    let Some(given) = call(post(), "web_search", input).await? else {
                        return Ok(vec![]);
                    };
                    let found = listed(&given["structuredContent"]["results"]);
                    Ok(hits(Some(found.ok_or(Fault::Other)?), "excerpts"))
                }
                Self::Perplexity => {
                    let input = json!({"query":query,"max_results":8});
                    let request =
                        post().header("X-Pplx-Integration", format!("opencode/{VERSION}"));
                    plain(request, input, "snippet").await
                }
                Self::Tavily => {
                    let input = json!({"query":query,"search_depth":"basic","chunks_per_source":3,"max_results":8});
                    let request = post().header("X-Client-Name", "opencode2");
                    plain(request, input, "content").await
                }
                Self::TinyFish => {
                    // With a key, only an opened session is answered.
                    let session = match key {
                        Some(_) => Some(open(&post).await?),
                        None => None,
                    };
                    let request = match &session {
                        Some(session) => post().header("Mcp-Session-Id", session),
                        None => post(),
                    };
                    let given = call(request, "search", json!({"query":query})).await?;
                    let found = given.and_then(|own| listed(&parsed(&own)["results"]));
                    Ok(hits(found, "snippet"))
                }
            }
        };
        let done = tokio::time::timeout(PATIENCE, work).await;
        done.unwrap_or(Err(Fault::Other))
    }
}

async fn sent(request: RequestBuilder, body: &Value, accept: &str) -> Result<Response, Fault> {
    let request = request.header(header::ACCEPT, accept);
    let request = request
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_string());
    let answer = request.send().await.map_err(|_| Fault::Other)?;
    if answer.status().is_success() {
        return Ok(answer);
    }
    let after = answer.headers().get(header::RETRY_AFTER);
    let after = after.and_then(|own| own.to_str().ok()).and_then(later);
    Err(Fault::Status {
        code: answer.status().as_u16(),
        after,
    })
}

async fn body(mut answer: Response) -> Result<String, Fault> {
    let mut bytes = Vec::new();
    while let Some(piece) = answer.chunk().await.map_err(|_| Fault::Other)? {
        if bytes.len() + piece.len() > SIZE {
            return Err(Fault::Other);
        }
        bytes.extend_from_slice(&piece);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// In seconds, or a date.
fn later(text: &str) -> Option<Duration> {
    if let Ok(seconds) = text.trim().parse::<f64>() {
        return Duration::try_from_secs_f64(seconds).ok();
    }
    let at = chrono::DateTime::parse_from_rfc2822(text.trim()).ok()?;
    let left = SystemTime::from(at).duration_since(SystemTime::now());
    Some(left.unwrap_or_default())
}

const EVENTS: &str = "application/json, text/event-stream";

/// Calls a tool of a server. `None` when it answered nothing.
async fn call(request: RequestBuilder, tool: &str, input: Value) -> Result<Option<Value>, Fault> {
    let asked = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":input}});
    let answer = body(sent(request, &asked, EVENTS).await?).await?;
    let Some(message) = message(&answer) else {
        return Ok(None);
    };
    if message["error"].is_object() {
        return Err(Fault::Other);
    }
    let given = &message["result"];
    if given["isError"] != true {
        // Every service answers with texts.
        let content = given["content"].as_array().ok_or(Fault::Other)?;
        let whole = content.iter().all(|item| item["text"].is_string());
        return whole.then(|| Some(given.clone())).ok_or(Fault::Other);
    }
    let told = given["content"].as_array().into_iter().flatten();
    let told = told.filter_map(|item| item["text"].as_str().filter(|text| !text.is_empty()));
    let told = told.collect::<Vec<_>>().join("\n");
    Err(Fault::Told(if told.is_empty() {
        format!("{tool} returned an error")
    } else {
        told
    }))
}

/// The message that answers, alone or among the events of a stream.
fn message(body: &str) -> Option<Value> {
    let read = |text: &str| {
        let own = serde_json::from_str::<Value>(text.trim()).ok()?;
        let answers = own.get("id").is_some() && own.get("method").is_none();
        let full = own["error"].is_object() || own.get("result").is_some();
        (answers && full).then_some(own)
    };
    if let Some(own) = read(body) {
        return Some(own);
    }
    let mut data = Vec::new();
    // Some close the stream without its last empty line.
    for line in body.lines().chain([""]) {
        if let Some(text) = line.strip_prefix("data:") {
            data.push(text.strip_prefix(' ').unwrap_or(text));
        }
        if line.is_empty() {
            if let Some(own) = read(&data.join("\n")) {
                return Some(own);
            }
            data.clear();
        }
    }
    None
}

async fn open(post: impl Fn() -> RequestBuilder) -> Result<String, Fault> {
    let hello = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18",
        "capabilities":{},"clientInfo":{"name":"opencode","version":"1.0"}}});
    let answer = sent(post(), &hello, EVENTS).await?;
    let session = answer.headers().get("mcp-session-id");
    let session = session.and_then(|own| own.to_str().ok()).map(str::to_owned);
    body(answer).await?;
    let session = session.ok_or(Fault::Other)?;
    let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    let request = post().header("Mcp-Session-Id", &session);
    sent(request, &ready, EVENTS).await?;
    Ok(session)
}

/// Asks a service that answers with its results alone.
async fn plain(request: RequestBuilder, input: Value, content: &str) -> Result<Vec<Hit>, Fault> {
    let answer = sent(request, &input, "application/json").await?;
    let answer = body(answer).await?;
    let answer = serde_json::from_str::<Value>(&answer).map_err(|_| Fault::Other)?;
    let found = listed(&answer["results"]).ok_or(Fault::Other)?;
    Ok(hits(Some(found), content))
}

fn text(given: &Value) -> String {
    let all = given["content"].as_array().into_iter().flatten();
    let mut all = all.filter_map(|item| item["text"].as_str());
    all.find(|text| !text.is_empty()).unwrap_or_default().into()
}

fn parsed(given: &Value) -> Value {
    serde_json::from_str(&text(given)).unwrap_or_default()
}

#[derive(Deserialize)]
struct Listed {
    url: String,
    title: Option<String>,
    #[serde(alias = "publish_date")]
    date: Option<String>,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}

fn listed(value: &Value) -> Option<Vec<Listed>> {
    Vec::deserialize(value).ok()
}

fn hits(found: Option<Vec<Listed>>, content: &str) -> Vec<Hit> {
    let found = found.into_iter().flatten().map(|own| {
        let text = match own.rest.get(content) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(parts)) => {
                let parts = parts.iter().filter_map(Value::as_str);
                parts.collect::<Vec<_>>().join("\n\n")
            }
            _ => String::new(),
        };
        Hit {
            url: own.url,
            title: own.title.filter(|title| !title.is_empty()),
            content: Some(text).filter(|text| !text.is_empty()),
            published: own.date.as_deref().and_then(moment),
        }
    });
    found.collect()
}

/// Exa answers with one text for all results.
fn exa(text: &str) -> Vec<Hit> {
    let blocks = text.split("\n\n---\n\n").filter_map(|block| {
        let line = |name: &str| {
            let mut lines = block.lines();
            let own = lines
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim);
            own.filter(|own| !own.is_empty())
        };
        let known = |own: &&str| *own != "N/A";
        let content = block.split_inclusive('\n').scan(0, |at, line| {
            let start = *at;
            *at += line.len();
            Some((start, line))
        });
        let content = content.into_iter().find_map(|(at, line)| {
            let mut names = ["Highlights:", "Text:"].into_iter();
            names
                .find(|name| line.starts_with(name))
                .map(|name| block[at + name.len()..].trim())
        });
        Some(Hit {
            url: line("URL:")?.into(),
            title: line("Title:").filter(known).map(str::to_owned),
            content: content.filter(|own| !own.is_empty()).map(str::to_owned),
            published: line("Published:").filter(known).and_then(moment),
        })
    });
    blocks.collect()
}

/// A date of the services, in milliseconds. A day alone starts in UTC, a time without zone is local.
fn moment(text: &str) -> Option<i64> {
    let text = text.trim();
    if let Ok(at) = text.parse::<jiff::Timestamp>() {
        return Some(at.as_millisecond());
    }
    let zoned = |at: jiff::civil::DateTime, zone| {
        let at = at.to_zoned_datetime(zone).ok()?;
        Some(at.timestamp().as_millisecond())
    };
    let utc = jiff::tz::TimeZone::UTC;
    let month = format!("{text}-01");
    let day = text
        .parse::<jiff::civil::Date>()
        .or_else(|_| month.parse::<jiff::civil::Date>());
    match (day, text.parse::<jiff::civil::DateTime>()) {
        (_, Ok(at)) if text.contains(':') => zoned(at, jiff::tz::TimeZone::system()),
        (Ok(day), _) => zoned(day.into(), utc),
        _ => {
            let at = chrono::DateTime::parse_from_rfc2822(text).ok()?;
            Some(at.timestamp_millis())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_of_exa_are_split() {
        let text = "Title: One\nURL: https://a.b\nPublished: 2026-01-02\nHighlights:\nfirst\nsecond\n\n---\n\nTitle: N/A\nURL: https://c.d\nPublished: N/A\nText: short\n\n---\n\nTitle: No address";
        let found = exa(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title.as_deref(), Some("One"));
        assert_eq!(found[0].content.as_deref(), Some("first\nsecond"));
        assert_eq!(found[0].published, Some(1_767_312_000_000));
        assert_eq!((&found[1].title, found[1].published), (&None, None));
        assert_eq!(found[1].content.as_deref(), Some("short"));
    }

    #[test]
    fn only_the_answer_of_a_stream_counts() {
        let stream = "event: message\ndata: {\"method\":\"notifications/message\",\"params\":{}}\n\nevent: message\ndata: {\"id\":1,\ndata: \"result\":{\"a\":1}}";
        assert_eq!(message(stream).unwrap()["result"]["a"], 1);
        assert_eq!(message("{\"id\":1,\"result\":2}").unwrap()["result"], 2);
        assert!(message("data: {\"id\":1,\"method\":\"ping\"}\n\n").is_none());
        assert!(message("").is_none());
    }

    #[test]
    fn dates_and_delays_have_several_forms() {
        let day = Some(1_767_312_000_000);
        assert_eq!(moment("2026-01-02"), day);
        assert_eq!(moment("2026-01-02T00:00:00.000Z"), day);
        assert_eq!(moment("Fri, 02 Jan 2026 00:00:00 GMT"), day);
        assert_eq!(moment("2026-01"), Some(1_767_225_600_000));
        assert_eq!(moment("soon"), None);
        assert_eq!(later("1.5"), Some(Duration::from_millis(1500)));
        let past = later("Fri, 02 Jan 2015 00:00:00 GMT");
        assert_eq!(past, Some(Duration::ZERO));
        assert_eq!(later("-1"), None);
    }
}
