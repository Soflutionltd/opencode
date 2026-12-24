use arccode_server::transfer::Request;
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

#[napi]
pub fn plan_transfer(input: String) -> Result<String> {
    let request: Request = serde_json::from_str(&input)
        .map_err(|_| Error::from_reason("Invalid ArcCode transfer request"))?;
    serde_json::to_string(&request.plan())
        .map_err(|_| Error::from_reason("Invalid ArcCode transfer response"))
}
