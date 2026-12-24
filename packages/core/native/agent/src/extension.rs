use arccode_agent_runtime::extension::Worker;
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;
use std::path::PathBuf;

#[napi]
pub struct ExtensionWorker(Worker);

#[napi]
impl ExtensionWorker {
    #[napi(factory)]
    pub async fn start() -> Result<Self> {
        let path = std::env::var_os("ARCCODE_EXTENSION_EXECUTABLE")
            .map(PathBuf::from)
            .ok_or_else(|| Error::from_reason("Missing ArcCode extension worker"))?;
        Worker::spawn(&path).map(Self).map_err(Error::from_reason)
    }
    #[napi]
    pub async fn request(&self, frame: String) -> Result<String> {
        self.0.request(&frame).await.map_err(Error::from_reason)
    }
    #[napi]
    pub async fn close(&self) -> Result<()> {
        self.0.close().await.map_err(Error::from_reason)
    }
}
