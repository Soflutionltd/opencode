//! Gives the page's warming workers (index.html) what they call: the functions the page runs
//! first, in the order it first runs them, split into lanes (one worker each), in a table of their
//! own (`__warm`), with the stack pointer (`__warm_sp`) and each lane's length and each function's
//! parameter types (custom section `rune.warm`).
//!
//! Chromium compiles a WebAssembly function the first time it runs, on the thread that runs it:
//! about 7,000 functions, some 180 ms of the page's thread, before the first frame, and 700 more
//! under the first click and key. Workers given the same module share its compiled code with the
//! page. Each calls its lane's functions with zeros and the stack pointer near 0: a function
//! compiles, then traps at its first write to its stack frame, or runs to its end on zeros. What
//! runs never reaches the page: each worker's instance has its own memory and throwing imports.
//!
//! The list (apps/web/warm.txt) holds keys of the functions' names, so it outlives a build; a name
//! the module no longer has is skipped, and a function new to the path compiles on the page as
//! before. It comes from a trace of the page over wasm-bindgen's output (names kept), without the
//! functions that ran on (or ran long) when called this way.
use super::{
    files::{Section, leb, sections},
    read, text, write,
};
use crate::repo::Failed;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

/// Reads a module on from a place.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn number(&mut self) -> Option<usize> {
        let (value, at) = leb(self.bytes, self.at)?;
        self.at = at;
        Some(value)
    }

    fn name(&mut self) -> Option<&'a [u8]> {
        let length = self.number()?;
        let end = self.at.checked_add(length)?;
        let name = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(name)
    }

    fn limits(&mut self) -> Option<()> {
        let flags = self.byte()?;
        self.number()?;
        if flags & 1 != 0 {
            self.number()?;
        }
        Some(())
    }

    /// A type of value as one letter: i32 i, i64 I, f32 f, f64 d, v128 v, a reference r.
    fn letter(&mut self) -> Option<char> {
        Some(match self.byte()? {
            // The type a reference is of.
            0x63 | 0x64 => {
                while self.byte()? & 0x80 != 0 {}
                'r'
            }
            0x7f => 'i',
            0x7e => 'I',
            0x7d => 'f',
            0x7c => 'd',
            0x7b => 'v',
            0x69..=0x74 => 'r',
            _ => return None,
        })
    }
}

fn hashes(units: impl Iterator<Item = u16>) -> (u32, u32) {
    let units = units.collect::<Vec<_>>();
    let digit = |unit: &u16| matches!(*unit, 0x30..=0x39 | 0x61..=0x66);
    let (mut a, mut b) = (0x811c_9dc5_u32, 0x0100_0193 ^ 0x5bd1_e995_u32);
    let mut at = 0;
    while at < units.len() {
        // The hash that tells crates of a name apart: `[0123456789abcdef]`.
        let inner = units.get(at + 1..at + 17).filter(|_| units[at] == 0x5b);
        if inner.is_some_and(|inner| units.get(at + 17) == Some(&0x5d) && inner.iter().all(digit)) {
            at += 18;
            continue;
        }
        let unit = u32::from(units[at]);
        a = (a ^ unit).wrapping_mul(0x0100_0193);
        b = (b ^ unit).wrapping_mul(0x0100_0195);
        at += 1;
    }
    (a, b)
}

/// A function's key: two 32-bit FNV-1a hashes of its name without what changes from build to build.
fn key(name: &[u8]) -> u64 {
    let (a, b) = if name.is_ascii() {
        hashes(name.iter().map(|byte| u16::from(*byte)))
    } else {
        hashes(String::from_utf8_lossy(name).encode_utf16())
    };
    u64::from(a) << 32 | u64::from(b)
}

struct Warm {
    lanes: Vec<Vec<usize>>,
    missing: usize,
    tables: usize,
    stack: usize,
    signatures: Vec<String>,
}

/// The lanes as functions of the module, or why it is not one this can add to: the page then
/// compiles as it always has.
fn resolve(
    module: &[u8],
    sections: &[Section],
    lanes: &[Vec<Option<u64>>],
) -> Result<Warm, String> {
    let find = |id: u8| {
        let own = sections.iter().find(|own| own.id == id && id != 0)?;
        Some(Reader {
            bytes: &module[..own.end],
            at: own.start,
        })
    };
    let cut = || "a section that is cut".to_owned();
    let mut types = Vec::new();
    if let Some(mut own) = find(1) {
        for _ in 0..own.number().ok_or_else(cut)? {
            if own.byte() != Some(0x60) {
                return Err("a type that is not a plain function type".into());
            }
            let mut part = || {
                let count = own.number()?;
                (0..count).map(|_| own.letter()).collect::<Option<String>>()
            };
            let parts = part().zip(part());
            types.push(parts.ok_or("a type of value that is not known")?.0);
        }
    }
    // Functions and tables count from the imported ones.
    let (mut functions, mut tables) = (Vec::new(), 0);
    if let Some(mut own) = find(2) {
        for _ in 0..own.number().ok_or_else(cut)? {
            let kind = own.name().and(own.name()).and(own.byte());
            let read = match kind {
                Some(0) => own.number().map(|kind| functions.push(kind)),
                Some(1) => {
                    tables += 1;
                    own.byte().and(own.limits())
                }
                Some(2) => own.limits(),
                Some(3) => own.byte().and(own.byte()).map(drop),
                Some(4) => own.byte().and(own.number()).map(drop),
                _ => None,
            };
            read.ok_or("an import that is not known")?;
        }
    }
    if let Some(mut own) = find(3) {
        for _ in 0..own.number().ok_or_else(cut)? {
            functions.push(own.number().ok_or_else(cut)?);
        }
    }
    let needed = find(4).zip(find(7)).zip(find(9));
    let ((mut own, mut exports), _) =
        needed.ok_or("no table, export or element section to add to")?;
    tables += own.number().ok_or_else(cut)?;
    for _ in 0..exports.number().ok_or_else(cut)? {
        if exports.name().ok_or_else(cut)? == b"__warm" {
            return Err("the module already has its warming table".into());
        }
        exports.byte().and(exports.number()).ok_or_else(cut)?;
    }
    // The names of the functions, and of the stack pointer.
    let names = sections
        .iter()
        .find(|own| own.name == Some(b"name"))
        .ok_or("no name section")?;
    let mut own = Reader {
        bytes: &module[..names.end],
        at: names.start,
    };
    own.name().ok_or_else(cut)?;
    let wanted = lanes
        .iter()
        .flatten()
        .flatten()
        .copied()
        .collect::<HashSet<_>>();
    let (mut found, mut stack) = (HashMap::<u64, Vec<usize>>::new(), None);
    while let Some(kind) = own.byte() {
        let size = own.number().ok_or_else(cut)?;
        let end = own.at + size;
        if kind == 1 || kind == 7 {
            for _ in 0..own.number().ok_or_else(cut)? {
                let (index, name) = own.number().zip(own.name()).ok_or_else(cut)?;
                if kind == 7 && name == b"__stack_pointer" {
                    stack = Some(index);
                } else if kind == 1 {
                    let key = key(name);
                    if wanted.contains(&key) {
                        found.entry(key).or_default().push(index);
                    }
                }
            }
        }
        own.at = end;
    }
    let stack = stack.ok_or("no __stack_pointer global")?;
    // One whose parameters can't come from JavaScript (v128) is left out, and each goes in the
    // first lane that names it.
    let signature = |index: usize| functions.get(index).and_then(|own| types.get(*own));
    let (mut seen, mut missing) = (HashSet::new(), 0);
    let mut resolved = Vec::new();
    for lane in lanes {
        let mut own = Vec::new();
        for key in lane {
            let Some(indices) = key.as_ref().and_then(|key| found.get(key)) else {
                missing += 1;
                continue;
            };
            for index in indices {
                let plain = signature(*index).is_some_and(|own| !own.contains('v'));
                if plain && seen.insert(*index) {
                    own.push(*index);
                }
            }
        }
        resolved.push(own);
    }
    if resolved.iter().all(Vec::is_empty) {
        return Err("no listed function is in this module".into());
    }
    let signatures = resolved
        .iter()
        .flatten()
        .filter_map(|index| signature(*index).cloned());
    Ok(Warm {
        signatures: signatures.collect(),
        lanes: resolved,
        missing,
        tables,
        stack,
    })
}

fn number(mut value: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

fn string(own: &str) -> Vec<u8> {
    [number(own.len()), own.as_bytes().to_vec()].concat()
}

fn rebuild(
    module: &[u8],
    sections: &[Section],
    warm: Option<&Warm>,
    names: bool,
) -> Option<Vec<u8>> {
    let mut out = module[..8].to_vec();
    let mut section = |id: u8, body: Vec<u8>| {
        out.push(id);
        out.extend(number(body.len()));
        out.extend(body);
    };
    for own in sections {
        if !names && matches!(own.name, Some(b"name" | b"producers")) {
            continue;
        }
        let whole = || module[own.start..own.end].to_vec();
        let Some(warm) = warm else {
            section(own.id, whole());
            continue;
        };
        let all = warm
            .lanes
            .iter()
            .flatten()
            .map(|index| number(*index))
            .collect::<Vec<_>>();
        let count = number(all.len());
        let table = number(warm.tables);
        // A list of the section gets more entries after its own.
        let (added, entries) = match own.id {
            4 => (1, [&[0x70, 0x01][..], &count, &count].concat()),
            9 => {
                let head = [&[0x02][..], &table, &[0x41, 0x00, 0x0b, 0x00], &count].concat();
                (1, [head, all.concat()].concat())
            }
            7 => {
                let table = [string("__warm"), vec![0x01], table].concat();
                let stack = [string("__warm_sp"), vec![0x03], number(warm.stack)].concat();
                (2, [table, stack].concat())
            }
            _ => {
                section(own.id, whole());
                continue;
            }
        };
        let (old, at) = leb(module, own.start)?;
        section(
            own.id,
            [&number(old + added)[..], &module[at..own.end], &entries].concat(),
        );
    }
    if let Some(warm) = warm {
        let lanes = warm
            .lanes
            .iter()
            .map(|lane| lane.len().to_string())
            .collect::<Vec<_>>();
        let about = format!("{};{}", lanes.join(" "), warm.signatures.join(","));
        section(0, [string("rune.warm"), about.into_bytes()].concat());
    }
    Some(out)
}

pub fn run(path: &Path, list: &Path, names: bool) -> Result<(), Failed> {
    let module = read(path)?;
    let cut = || format!("{}: not a whole module", path.display());
    let sections = sections(&module).ok_or_else(cut)?;
    // `# lane` starts one, and each other line is the key of a function.
    let mut lanes = Vec::<Vec<_>>::new();
    for line in text(list)?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if line.starts_with("# lane") {
            lanes.push(vec![]);
        } else if let Some(lane) = lanes.last_mut() {
            lane.push(
                u64::from_str_radix(line, 16)
                    .ok()
                    .filter(|_| line.len() == 16),
            );
        }
    }
    let warm = resolve(&module, &sections, &lanes);
    write(
        path,
        rebuild(&module, &sections, warm.as_ref().ok(), names).ok_or_else(cut)?,
    )?;
    match warm {
        Ok(warm) => {
            let lengths = warm.lanes.iter().map(|lane| lane.len().to_string());
            println!(
                "web-warm: {} functions to warm in {} lanes ({} listed names not in this module)",
                lengths.collect::<Vec<_>>().join(" + "),
                warm.lanes.len(),
                warm.missing
            );
        }
        Err(why) => eprintln!("web-warm: {why}; nothing to warm"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_outlives_the_hash_of_a_crate() {
        assert_eq!(
            key(b"one[0123456789abcdef]::f"),
            key(b"one[fedcba9876543210]::f")
        );
        assert_ne!(key(b"one[0123456789abcdef]::f"), key(b"one::g"));
        assert_ne!(key(b"one[0123456789abcdeg]"), key(b"one"));
        assert_eq!(key("é[0123456789abcdef]".as_bytes()), key("é".as_bytes()));
    }
}
