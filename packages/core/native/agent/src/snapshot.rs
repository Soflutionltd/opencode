//! REPL snapshots use standard Zstandard frames. Own the input while work runs off-thread.
use napi::bindgen_prelude::{AsyncTask, Buffer, Error, Result};
use napi::{Env, Task};
use napi_derive::napi;

pub struct Snapshot {
    bytes: Vec<u8>,
    level: Option<i32>,
}

impl Task for Snapshot {
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<Self::Output> {
        match self.level {
            Some(level) => zstd::bulk::compress(&self.bytes, level),
            None => restore(&self.bytes),
        }
        .map_err(|error| Error::from_reason(format!("Snapshot codec failed: {error}")))
    }

    fn resolve(&mut self, _: Env, output: Self::Output) -> Result<Buffer> {
        Ok(output.into())
    }
}

fn restore(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    // Reserve once for ordinary single-frame snapshots. Do not trust an arbitrary
    // size header for preallocation or truncate legacy multi-frame streams.
    if let Ok(Some(size)) = zstd::zstd_safe::get_frame_content_size(bytes)
        && size <= 64 * 1024 * 1024
        && zstd::zstd_safe::find_frame_compressed_size(bytes) == Ok(bytes.len())
    {
        return zstd::bulk::decompress(bytes, size as usize);
    }
    zstd::stream::decode_all(bytes)
}

#[napi]
pub fn compress_snapshot(bytes: &[u8], level: i32) -> AsyncTask<Snapshot> {
    AsyncTask::new(Snapshot {
        bytes: bytes.to_vec(),
        level: Some(level),
    })
}

#[napi]
pub fn decompress_snapshot(bytes: &[u8]) -> AsyncTask<Snapshot> {
    AsyncTask::new(Snapshot {
        bytes: bytes.to_vec(),
        level: None,
    })
}
