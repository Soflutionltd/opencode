//! Offline E5 adapter for the embedded MemoryPilot core only.
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use ort::{session::Session, value::{Tensor, DynValue}};
use tokenizers::{Tokenizer, TruncationParams};

pub fn model_label() -> &'static str { "multilingual-e5-small-onnx-614241f-512-v1" }
pub fn vector_dim() -> usize { 384 }
pub fn quantized_blob_len() -> usize { vector_dim() + 4 }
pub fn fastembed_cache_dir() -> PathBuf { std::env::temp_dir() }
pub(crate) fn hf_file(_: &str, _: &str, _: bool) -> Result<PathBuf, String> {
    Err("External models are disabled in ArcCode".into())
}
pub fn release_freed_memory() {}
pub fn model_is_down() -> bool { engine().is_err() }
pub fn prefetch() -> Result<(), String> { engine().map(|_| ()) }
pub fn is_cached() -> bool { paths().is_ok_and(|p| p.join("model.onnx").is_file() && p.join("tokenizer.json").is_file()) }
fn paths() -> Result<PathBuf, String> {
    Ok(std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("../Resources/E5"))
}

struct Model { session: Session, tokenizer: Tokenizer }

fn engine() -> Result<&'static Mutex<Model>, String> {
    static MODEL: OnceLock<Result<Mutex<Model>, String>> = OnceLock::new();
    MODEL.get_or_init(|| load().map(Mutex::new).map_err(|e|e.to_string())).as_ref().map_err(Clone::clone)
}

fn load() -> Result<Model, Box<dyn std::error::Error + Send + Sync>> {
    let dir = paths()?;
    let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))?;
    tokenizer.with_truncation(Some(TruncationParams { max_length: 512, ..Default::default() }))?;
    let session = Session::builder()?.with_intra_threads(4).map_err(|e|e.to_string())?.with_memory_pattern(false).map_err(|e|e.to_string())?
        .commit_from_file(dir.join("model.onnx"))?;
    Ok(Model { session, tokenizer })
}

fn encode(text: &str) -> Result<Vec<f32>, Box<dyn std::error::Error + Send + Sync>> {
    let mut engine = engine()?.lock().map_err(|_| "Memory encoder unavailable")?;
    let tokens = engine.tokenizer.encode(text, true)?;
    let len = tokens.len();
    if len == 0 { return Err("Empty memory".into()); }
    let ids = tokens.get_ids().iter().map(|v| i64::from(*v)).collect::<Vec<_>>();
    let inputs: Vec<(String, DynValue)> = vec![
        ("input_ids".into(), Tensor::from_array(([1, len], ids))?.into_dyn()),
        ("attention_mask".into(), Tensor::from_array(([1, len], vec![1_i64; len]))?.into_dyn()),
        ("token_type_ids".into(), Tensor::from_array(([1, len], vec![0_i64; len]))?.into_dyn()),
    ];
    let outputs = engine.session.run(inputs)?;
    let (shape, values) = outputs.get("last_hidden_state").ok_or("Missing hidden state")?.try_extract_tensor::<f32>()?;
    if **shape != [1, len as i64, vector_dim() as i64] { return Err("Wrong embedding dimensions".into()); }
    let mut last = vec![0.0_f32; vector_dim()];
    for token in values.chunks_exact(vector_dim()) {
        for (sum, component) in last.iter_mut().zip(token) { *sum += *component; }
    }
    let norm = last.iter().map(|v| v * v).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= 0.0 { return Err("Invalid embedding".into()); }
    Ok(last.iter().map(|v| v / norm).collect())
}
pub fn embed_query(text: &str) -> Result<Vec<f32>, String> {
    encode(&format!("query: {text}")).map_err(|e|e.to_string())
}
pub fn embed_text(text: &str) -> Result<Vec<f32>, String> { encode(&format!("passage: {text}")).map_err(|e|e.to_string()) }
pub fn embed_batch(texts: &[&str]) -> Result<Vec<Vec<f32>>, String> { texts.iter().map(|t| embed_text(t)).collect() }
