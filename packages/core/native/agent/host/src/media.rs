use crate::{Failure, Shared, unavailable};
use arccode_server::{
    Store,
    media::Media,
    transfer::{Plan, Request},
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn load(db: &Store, hash: &str) -> Result<Option<Media>, Failure> {
    let blob = db.media(hash).map_err(|_| unavailable())?;
    if let Some(value) = &blob
        && format!("{:x}", Sha256::digest(&value.bytes)) != hash
    {
        return Err(unavailable());
    }
    Ok(blob)
}

pub async fn get(
    State(host): State<Shared>,
    Path(hash): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    host.read(move|db|{
        let blob=load(db,&hash)?.ok_or_else(||Failure(StatusCode::NOT_FOUND,json!({
            "_tag":"FileNotFoundError","path":format!("/api/experimental/media/{hash}"),"message":format!("Media blob not found: {hash}")
        })))?;
        let mime=match blob.mime.as_str(){
            "image/png"|"image/jpeg"|"image/gif"|"image/webp"=>blob.mime,
            _=>"application/octet-stream".to_owned()
        };
        let etag=format!("\"{hash}\"");
        let request=Request::media(blob.bytes.len() as u64,etag.clone(),headers.get(header::IF_NONE_MATCH).and_then(|h|h.to_str().ok()).map(String::from));
        let policy=[(header::CONTENT_DISPOSITION,"attachment"),(header::CONTENT_SECURITY_POLICY,"default-src 'none'; img-src 'self'; media-src 'self'; sandbox"),(header::CACHE_CONTROL,"private, max-age=31536000, immutable"),(header::ETAG,etag.as_str())];
        if matches!(request.plan(),Plan::Unchanged{..}) {
            return Ok((StatusCode::NOT_MODIFIED,policy).into_response());
        }
        Ok((policy,[(header::CONTENT_TYPE,mime)],blob.bytes).into_response())
    }).await
}

// A client capability cannot enable media references without the location's
// effective feature flag. Return the self-contained representation.
pub fn restore(db: &Store, item: &mut Value, tool: bool) -> Result<(), Failure> {
    let Some(hash) = item["uri"]
        .as_str()
        .and_then(|uri| uri.strip_prefix("media:"))
    else {
        return Ok(());
    };
    let bytes = load(db, hash)?;
    let mime = item["mime"].as_str().ok_or_else(unavailable)?.to_owned();
    let fields = item.as_object_mut().ok_or_else(unavailable)?;
    fields.remove("uri");
    if let Some(blob) = bytes {
        let encoded = STANDARD.encode(blob.bytes);
        if tool {
            item["uri"] = format!("data:{mime};base64,{encoded}").into();
        } else {
            item["data"] = encoded.into();
        }
    } else {
        let name = item["name"]
            .as_str()
            .map_or_else(|| mime.clone(), |name| format!("{name} ({mime})"));
        let text = format!("[media unavailable: {name}]");
        if tool {
            *item = json!({"type":"text","text":text});
        } else {
            item["mime"] = "text/plain".into();
            item["data"] = STANDARD.encode(text).into();
        }
    }
    Ok(())
}
