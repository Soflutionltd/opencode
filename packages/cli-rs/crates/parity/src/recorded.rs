//! What the original TypeScript client answered, recorded from its last version (tag `old-bun-code`).

use serde_json::Value;
use std::path::PathBuf;

/// The file that holds the answer of `script` to `args` and `input`.
fn file(script: &str, args: &[&str], input: &Value) -> PathBuf {
    let mut asked = format!("{args:?}");
    canonical(input, &mut asked);
    // FNV-1a, so that the name does not depend on the version of Rust.
    let hash = asked
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    super::fixtures_dir().join(format!("recorded/{script}-{hash:016x}.json"))
}

/// JSON with its keys in order, whether or not the build keeps the order they were written in.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(key, _)| key.as_str());
            for (key, value) in entries {
                out.push_str(&format!("{key:?}:"));
                canonical(value, out);
            }
        }
        Value::Array(values) => {
            out.push('[');
            values.iter().for_each(|value| canonical(value, out));
            out.push(']');
        }
        value => out.push_str(&format!("{value},")),
    }
}

/// The recorded answer of `script` to `args` and `input`. Changing the input of a test needs a new recording.
#[track_caller]
pub fn recorded(script: &str, args: &[&str], input: &Value) -> Value {
    let path = file(script, args, input);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).unwrap()
}
