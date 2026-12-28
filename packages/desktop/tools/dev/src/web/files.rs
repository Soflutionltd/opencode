//! What is done to the built files themselves.
use super::{json, read, sha256, text, walk, write};
use crate::{re, repo::Failed};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::Mutex,
};

/// Reads the numbers of a module: an unsigned LEB128, and where the next byte is.
pub fn leb(bytes: &[u8], mut at: usize) -> Option<(usize, usize)> {
    let mut value = 0_u64;
    for by in (0..35).step_by(7) {
        let byte = *bytes.get(at)?;
        at += 1;
        value |= u64::from(byte & 0x7f) << by;
        if byte & 0x80 == 0 {
            let value = u32::try_from(value).ok()?;
            return Some((usize::try_from(value).ok()?, at));
        }
    }
    None
}

pub struct Section<'a> {
    pub id: u8,
    /// Where it starts with its head, where its content does, and where it ends.
    pub head: usize,
    pub start: usize,
    pub end: usize,
    /// The name of a custom one, whose content starts with it.
    pub name: Option<&'a [u8]>,
}

pub fn sections(module: &[u8]) -> Option<Vec<Section<'_>>> {
    if !module.starts_with(b"\0asm") {
        return None;
    }
    let (mut found, mut head) = (Vec::new(), 8);
    while head < module.len() {
        let id = module[head];
        let (size, start) = leb(module, head + 1)?;
        let end = start.checked_add(size).filter(|end| *end <= module.len())?;
        let name = if id == 0 {
            let (length, at) = leb(module, start)?;
            Some(module.get(at..at.checked_add(length)?)?)
        } else {
            None
        };
        found.push(Section {
            id,
            head,
            start,
            end,
            name,
        });
        head = end;
    }
    Some(found)
}

/// Drops the `name` and `producers` sections.
pub fn strip(chunks: &[&str]) -> Result<(), Failed> {
    for chunk in chunks {
        let bytes = read(chunk.as_ref())?;
        let sections = sections(&bytes).ok_or_else(|| format!("not a whole module: {chunk}"))?;
        let kept = sections
            .iter()
            .filter(|own| !matches!(own.name, Some(b"name" | b"producers")));
        let kept = kept
            .map(|own| &bytes[own.head..own.end])
            .collect::<Vec<_>>();
        if kept.len() < sections.len() {
            write(chunk.as_ref(), [&bytes[..8], &kept.concat()].concat())?;
        }
    }
    Ok(())
}

pub fn manifest(from: &Path, folder: &Path) -> Result<(), Failed> {
    let mut manifest = json(from)?;
    if manifest["main"].is_object() {
        manifest["main"]["file"] = "app_bg.wasm".into();
    }
    let refresh = |entry: &mut Value| {
        let Some(file) = entry["file"].as_str() else {
            return Ok(());
        };
        let bytes = read(&folder.join(file))?;
        entry["raw_bytes"] = bytes.len().into();
        entry["sha256"] = sha256(bytes).into();
        Ok::<_, Failed>(())
    };
    for name in ["main", "shared"] {
        if manifest[name].is_object() {
            refresh(&mut manifest[name])?;
        }
    }
    for chunk in manifest["chunks"].as_array_mut().into_iter().flatten() {
        refresh(chunk)?;
    }
    let text = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    write(&folder.join("split-manifest.json"), text + "\n")
}

const MAX_PACK: usize = 4 * 1024 * 1024;
const MAX_MODULES: u32 = 1024;

/// Why a pack of plugin bytecode can not be read by the page, if so.
fn pack(bytes: &[u8]) -> Result<(), String> {
    let number = |at: usize| {
        let own = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(own))
    };
    if bytes.len() < 12 || bytes.len() > MAX_PACK {
        return Err(format!("size out of bounds: {}", bytes.len()));
    }
    if !bytes.starts_with(b"PSBP") {
        return Err("bad magic".into());
    }
    if number(4) != Some(1) {
        return Err(format!("unsupported version {:?}", number(4)));
    }
    let count = number(8).filter(|count| *count <= MAX_MODULES);
    let count = count.ok_or_else(|| format!("module count exceeds {MAX_MODULES}"))?;
    let mut at = 12_usize;
    // Each module is a path, then its bytecode, each after its length.
    for _ in 0..count * 2 {
        let length = number(at).and_then(|length| usize::try_from(length).ok());
        let end = length.and_then(|length| (at + 4).checked_add(length));
        at = end.filter(|end| *end <= bytes.len()).ok_or("truncated")?;
    }
    if at == bytes.len() {
        Ok(())
    } else {
        Err("has trailing bytes".into())
    }
}

/// The hash of each pack, when those staged, the index and the module all agree.
pub fn packs(
    staged: &Path,
    index: &Path,
    builtins: &Path,
) -> Result<BTreeMap<String, String>, Failed> {
    let failed = |what: String| format!("web plugin packs verify failed: {what}");
    let index = json(index)?;
    let index = index.as_array().filter(|own| !own.is_empty());
    let index = index.ok_or_else(|| failed("index.json must be a non-empty array".into()))?;
    let code = text(builtins)?;
    let block = re!(r"pub static PSBC_PACKS:\s*&\[\(&str,\s*&str\)\]\s*=\s*&\[([\s\S]*?)\r?\n\];");
    let block = block.captures(&code);
    let block =
        block.ok_or_else(|| failed(format!("PSBC_PACKS not found in {}", builtins.display())))?;
    let mut embedded = HashMap::new();
    for own in re!(r#"\("([^"]+)",\s*"([0-9a-f]{16})"\)"#).captures_iter(&block[1]) {
        if embedded
            .insert(own[1].to_owned(), own[2].to_owned())
            .is_some()
        {
            return Err(failed(format!("duplicate PSBC_PACKS entry: {}", &own[1])));
        }
    }
    let mut verified = BTreeMap::new();
    for entry in index {
        let field = |name: &str| entry[name].as_str();
        let entry = field("id").zip(field("file")).zip(field("hash"));
        let ((id, file), hash) =
            entry.ok_or_else(|| failed("malformed index.json entry".into()))?;
        if !re!(r"^[a-z][a-z0-9-]{0,63}$").is_match(id) || file != format!("{id}.psbcpack") {
            return Err(failed(format!("invalid entry {id} with file {file}")));
        }
        if embedded.get(id).map(String::as_str) != Some(hash) {
            return Err(failed(format!(
                "index.json hash mismatch vs PSBC_PACKS for {id} (index={hash}, psbc_packs={:?})",
                embedded.get(id)
            )));
        }
        let bytes = read(&staged.join(file))?;
        pack(&bytes).map_err(|error| failed(format!("{file} {error}")))?;
        let actual = crate::checks::fnv([&bytes[..]].into_iter());
        if actual != hash {
            return Err(failed(format!(
                "{file} FNV-1a mismatch (expected={hash}, actual={actual})"
            )));
        }
        if verified.insert(id.to_owned(), actual).is_some() {
            return Err(failed(format!("duplicate index.json id: {id}")));
        }
    }
    if embedded.len() != verified.len() {
        return Err(failed(format!(
            "PSBC_PACKS count ({}) != index.json count ({})",
            embedded.len(),
            verified.len()
        )));
    }
    let expected = verified
        .keys()
        .map(|id| staged.join(format!("{id}.psbcpack")));
    let expected = expected.collect::<BTreeSet<_>>();
    if let Some(extra) = walk(staged)?.iter().find(|file| !expected.contains(*file)) {
        return Err(failed(format!(
            "unexpected extra file: {}",
            extra.display()
        )));
    }
    Ok(verified)
}

/// Keeps which packs a module was built with beside it, or checks that they are still those.
pub fn sidecar(
    packs: &BTreeMap<String, String>,
    mode: &str,
    path: &Path,
    sum: &str,
    out: &str,
) -> Result<(), Failed> {
    match mode {
        "write" => {
            let kept = json!({ "wasm_sha256": sum, "out_dir": out, "packs": packs });
            let next = path.with_extension(format!("{}.tmp", std::process::id()));
            write(&next, format!("{kept}\n"))?;
            std::fs::rename(&next, path).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        "check" => {
            let kept = json(path)?;
            if kept["wasm_sha256"] != sum || kept["packs"] != json!(packs) {
                let pinned = kept["packs"].as_object().cloned().unwrap_or_else(Map::new);
                let moved = packs
                    .iter()
                    .filter(|(id, hash)| pinned.get(*id) != Some(&json!(hash)));
                let moved = moved
                    .map(|(id, _)| id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "web plugin packs verify failed: the module or its packs are not those of {} ({moved}); rebuild without -SkipCargo",
                    path.display()
                ));
            }
        }
        _ => return Err(format!("unknown mode: {mode}")),
    }
    let count = packs.len();
    println!(
        "web plugin packs: verified {count} files against index.json, PSBC_PACKS, and sidecar"
    );
    Ok(())
}

const TEXT: [&str; 8] = [
    "js",
    "html",
    "json",
    "webmanifest",
    "dic",
    "aff",
    "md",
    "body",
];
const BINARY: [&str; 4] = ["wasm", "otf", "ttf", "psbcpack"];

/// Leaves a compressed copy beside each file that gets smaller.
pub fn brotli(folder: &Path) -> Result<(), Failed> {
    use brotli::enc::backward_references::{BrotliEncoderMode, BrotliEncoderParams};
    let mut jobs = Vec::new();
    for path in walk(folder)? {
        let end = path
            .extension()
            .map(|end| end.to_string_lossy().to_lowercase());
        let end = end.unwrap_or_default();
        let mode = if TEXT.contains(&end.as_str()) {
            BrotliEncoderMode::BROTLI_MODE_TEXT
        } else if BINARY.contains(&end.as_str()) {
            BrotliEncoderMode::BROTLI_MODE_GENERIC
        } else {
            continue;
        };
        let size = path.metadata().map_or(0, |own| own.len());
        jobs.push((size, path, mode));
    }
    // The module takes longest: it goes first, while the others share the rest of the processor.
    jobs.sort_by_key(|(size, ..)| *size);
    let jobs = Mutex::new(jobs);
    let work = || {
        let (mut count, mut raw, mut packed) = (0, 0, 0);
        loop {
            let Some((_, path, mode)) = jobs.lock().ok().and_then(|mut jobs| jobs.pop()) else {
                return Ok::<_, Failed>((count, raw, packed));
            };
            let bytes = read(&path)?;
            let params = BrotliEncoderParams {
                mode,
                quality: 11,
                size_hint: bytes.len(),
                ..Default::default()
            };
            let mut out = Vec::new();
            brotli::BrotliCompress(&mut &bytes[..], &mut out, &params)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if out.len() < bytes.len() {
                let mut name = path.into_os_string();
                name.push(".br");
                write(name.as_ref(), &out)?;
                (count, raw, packed) = (count + 1, raw + bytes.len(), packed + out.len());
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let done = std::thread::scope(|scope| {
        let threads = (0..threads).map(|_| scope.spawn(work)).collect::<Vec<_>>();
        let joined = threads.into_iter().map(|own| own.join());
        joined
            .map(|own| own.unwrap_or_else(|_| Err("it stopped".into())))
            .collect::<Vec<_>>()
    });
    let (mut count, mut raw, mut packed) = (0, 0, 0);
    for part in done {
        let part = part?;
        (count, raw, packed) = (count + part.0, raw + part.1, packed + part.2);
    }
    println!("web brotli: {count} files, {raw} -> {packed} bytes");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_pack_or_module_is_refused() {
        let whole = b"PSBP\x01\0\0\0\x01\0\0\0\x01\0\0\0a\x02\0\0\0bc";
        assert_eq!(pack(whole), Ok(()));
        for end in 0..whole.len() {
            assert!(pack(&whole[..end]).is_err(), "{end}");
        }
        assert!(pack(&[&whole[..], b"d"].concat()).is_err());
        let module = b"\0asm\x01\0\0\0\0\x06\x04namex\x01\x01\0";
        let found = sections(module).unwrap_or_default();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, Some(&b"name"[..]));
        assert!(sections(&module[..module.len() - 1]).is_none());
        assert!(leb(&[0xff, 0xff, 0xff, 0xff, 0x1f], 0).is_none());
    }
}
