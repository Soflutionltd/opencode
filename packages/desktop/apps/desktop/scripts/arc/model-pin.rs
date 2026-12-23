//! Read-only adapter for the signed bundle. Never download or repair app resources.
use crate::model_mirror::MirroredFile;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::PathBuf;
use std::sync::OnceLock;

fn resource(tag: &str, file: &MirroredFile) -> Result<PathBuf, String> {
    let binary = std::env::current_exe().map_err(|error| error.to_string())?;
    Ok(binary
        .with_file_name("../Resources")
        .join(tag)
        .join(file.name))
}

pub(crate) fn is_cached(tag: &str, file: &MirroredFile) -> bool {
    resource(tag, file).is_ok_and(|path| path.metadata().is_ok_and(|meta| meta.len() == file.bytes))
}

pub(crate) fn checked_file(tag: &str, file: &MirroredFile) -> Result<PathBuf, String> {
    static TOKENIZER: OnceLock<Result<(), String>> = OnceLock::new();
    let path = resource(tag, file)?;
    let verify = || -> Result<(), String> {
        let mut input = std::fs::File::open(&path).map_err(|error| error.to_string())?;
        let mut hasher = Sha256::new();
        let mut buffer = [0; 65536];
        loop {
            let count = input.read(&mut buffer).map_err(|error| error.to_string())?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
        }
        if hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
            != file.sha256
        {
            return Err(format!("Invalid bundled model file: {}", file.name));
        }
        Ok(())
    };
    // These are the only three files in the bundled model, fixed for the process lifetime.
    static GRAPH: OnceLock<Result<(), String>> = OnceLock::new();
    static WEIGHTS: OnceLock<Result<(), String>> = OnceLock::new();
    let slot = match (tag, file.name) {
        ("model-embed-v1", "encoder.onnx") => &GRAPH,
        ("model-embed-v1", "encoder.onnx_data") => &WEIGHTS,
        ("model-embed-v1", "tokenizer.json") => &TOKENIZER,
        _ => return Err("Unsupported bundled model".into()),
    };
    slot.get_or_init(verify).clone()?;
    Ok(path)
}

pub(crate) fn repair(_: &str, _: &[MirroredFile]) -> usize {
    0
}
