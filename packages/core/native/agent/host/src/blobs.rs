use crate::{
    Failure, Reply, Shared, invalid, page_response,
    read::{bad_cursor, compact, cursor, decode},
    unavailable,
};
use arccode_server::{
    Store,
    blobs::Anchor,
    catalog::Direction,
    transfer::{Plan, Request},
};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

fn valid(id: &str) -> bool {
    id.len() == 31
        && id.starts_with("blob_")
        && id.as_bytes()[5..17]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        && id.as_bytes()[17..].iter().all(u8::is_ascii_alphanumeric)
}
fn missing(id: &str) -> Failure {
    Failure(
        StatusCode::NOT_FOUND,
        json!({"_tag":"BlobNotFoundError","blobID":id,"message":format!("Blob not found: {id}")}),
    )
}
fn find(db: &Store, id: &str) -> Result<Value, Failure> {
    if !valid(id) {
        return Err(invalid());
    }
    db.blob(id)
        .map_err(|_| unavailable())?
        .ok_or_else(|| missing(id))
}
fn info(mut row: Value) -> Value {
    let kind = match row["mime"].as_str().and_then(|mime| mime.split_once('/')) {
        Some((kind @ ("image" | "video" | "audio"), _)) => kind,
        _ => "file",
    };
    let mut entry = compact(
        json!({"type":kind,"id":row["id"],"sessionID":row["session_id"],"mime":row["mime"],
        "bytes":row["bytes"],"name":row["name"],"time":{"created":row["time_created"],"updated":row["time_updated"]}}),
    );
    if matches!(kind, "image" | "video") && !row["width"].is_null() && !row["height"].is_null() {
        entry["size"] = json!({"width":row["width"],"height":row["height"]})
    }
    if matches!(kind, "audio" | "video") && !row["duration_ms"].is_null() {
        entry["durationMs"] = row["duration_ms"].take()
    }
    if !row["metadata"].is_null() {
        entry["metadata"] = row["metadata"].take()
    }
    entry
}

#[derive(Deserialize)]
pub struct List {
    #[serde(rename = "sessionID")]
    session: Option<String>,
    mime: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
}

pub async fn list(State(host): State<Shared>, Query(query): Query<List>) -> Reply {
    let limit = query.limit.unwrap_or(50);
    if limit == 0
        || query
            .session
            .as_deref()
            .is_some_and(|s| !s.starts_with("ses"))
    {
        return Err(invalid());
    }
    let anchor = query.cursor.as_deref().map(decode::<Anchor>).transpose()?;
    if anchor.as_ref().is_some_and(|a| {
        !valid(&a.id) || a.session.as_deref().is_some_and(|s| !s.starts_with("ses"))
    }) {
        return Err(bad_cursor());
    }
    host.read(move|db|{
        let (session,mime)=match &anchor{
            Some(a)=>(a.session.as_deref(),a.mime.as_deref()),
            None=>(query.session.as_deref(),query.mime.as_deref())
        };
        let rows=db.blobs(session,mime,anchor.as_ref(),limit).map_err(|_|unavailable())?;
        let token=|row:&Value,direction:Direction|cursor(&compact(json!({"sessionID":session,"mime":mime,"id":row["id"],"time":row["time_created"],"direction":direction})));
        let mut page=json!({});
        if let (Some(first),Some(last))=(rows.first(),rows.last()){
            page["previous"]=token(first,Direction::Previous)?.into();
            page["next"]=token(last,Direction::Next)?.into();
        }
        Ok(page_response(rows.into_iter().map(info).collect(),page))
    }).await
}
pub async fn one(State(host): State<Shared>, Path(id): Path<String>) -> Reply {
    host.read(move |db| Ok(Json(json!({"data":info(find(db,&id)?)}))))
        .await
}

pub(super) fn download_type(mime: &str) -> &str {
    let lower = mime.to_ascii_lowercase();
    if lower.contains("/xml")
        || lower.contains("+xml")
        || [
            "text/html",
            "text/javascript",
            "application/javascript",
            "application/x-javascript",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return "text/plain; charset=utf-8";
    }
    mime
}

pub async fn content(
    State(host): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let lookup = id.clone();
    let row = host.read(move |db| find(db, &lookup)).await?;
    let size = row["bytes"].as_u64().ok_or_else(unavailable)?;
    let etag = format!("\"{id}\"");
    let value = |name| {
        headers
            .get(name)
            .and_then(|h| h.to_str().ok())
            .map(String::from)
    };
    let transfer = Request::blob(
        size,
        etag.clone(),
        value(header::IF_NONE_MATCH),
        value(header::RANGE),
        value(header::IF_RANGE),
    );
    let builder = Response::builder()
        .header(
            header::CONTENT_TYPE,
            download_type(row["mime"].as_str().ok_or_else(unavailable)?),
        )
        .header(header::CONTENT_DISPOSITION, "attachment")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; img-src 'self'; media-src 'self'; sandbox",
        )
        .header(
            header::CACHE_CONTROL,
            "private, max-age=31536000, immutable",
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag);
    let (status, offset, length, range) = match transfer.plan() {
        Plan::Unchanged { status } => {
            return builder
                .status(status)
                .body(Body::empty())
                .map_err(|_| unavailable());
        }
        Plan::Rejected {
            status,
            content_range,
        } => {
            return builder
                .status(status)
                .header(header::CONTENT_RANGE, content_range)
                .body(Body::empty())
                .map_err(|_| unavailable());
        }
        Plan::Body {
            status,
            offset,
            length,
            content_range,
        } => (status, offset, length, content_range),
    };
    let file = host
        .read(move |db| {
            db.blob_file(row["hash"].as_str().ok_or_else(unavailable)?)
                .map_err(|_| unavailable())?
                .ok_or_else(|| missing(&id))
        })
        .await?;
    if file.metadata().map_err(|_| unavailable())?.len() != size {
        return Err(unavailable());
    }
    let mut builder = builder
        .status(status)
        .header(header::CONTENT_LENGTH, length);
    if let Some(range) = range {
        builder = builder.header(header::CONTENT_RANGE, range)
    }
    let body = part(file, offset, length).await?;
    builder.body(body).map_err(|_| unavailable())
}

/// Sends part of a file. A slow client holds at most one chunk and blocks nothing.
pub(super) async fn part(file: std::fs::File, offset: u64, length: u64) -> Result<Body, Failure> {
    let mut file = tokio::fs::File::from_std(file);
    if offset != 0 {
        file.seek(io::SeekFrom::Start(offset))
            .await
            .map_err(|_| unavailable())?;
    }
    let stream = futures_util::stream::try_unfold((file, length), |(mut file, left)| async move {
        if left == 0 {
            return Ok::<_, io::Error>(None);
        }
        let mut chunk = vec![0; left.min(65536) as usize];
        file.read_exact(&mut chunk).await?;
        let remaining = left - chunk.len() as u64;
        Ok(Some((chunk, (file, remaining))))
    });
    Ok(Body::from_stream(stream))
}
