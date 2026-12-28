//! Moves the counts of an optimisation profile onto another build's symbol names.
//!
//! A `.profdata` names each function by its symbol, and every Rust (v0) symbol carries the hash of
//! each crate it mentions (`Cs<base 62>_<len><crate>`; the name of a crate-local function also
//! starts with its codegen unit, `<crate>.<the same hash in hex>-cgu.<n>;`). cargo derives that
//! hash from the crate's source revision and the hashes of its dependencies, so a Rune pin bump
//! changes the hash of every crate from the Rune repository and of every crate that depends on
//! one: a profile trained before names almost nothing after, although almost no function changed
//! (apps/desktop/pgo/README.md).
//!
//! Given the counts (trained on the old build) and the functions of the new build (read from the
//! new instrumented exe itself, no run needed; or the profile any run of it wrote, merged without
//! --sparse), this writes a profile with the old counts under the new names. A function keeps its
//! counts when its new name exists in the new build with the same control-flow hash, as LLVM
//! itself requires; the rest is dropped and counted.
use crate::{re, repo::Failed, symbols};
use md5::{Digest, Md5};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    process::{Command, ExitCode},
};

const USAGE: &str = "usage: dev-tools pgo-rekey --counts <old.profdata> --names <new exe | new.profdata> --out <out.profdata>
  --old-names <old exe | old.profdata>  the old build's own full list, so that which crate became
                                        which is read from two complete lists; without it, from the
                                        functions that have counts
  --stamp <target>.txt --commit <sha> --rune <rev>
                                        rewrites these lines of the stamp and appends what was kept
  --min-kept 90                         writes nothing and fails when fewer than this share of the
                                        functions, in percent, keep their counts: train again
  --report <file.json>                  writes what is printed";

/// A function: its name, its control-flow hash, and the lines after its name in a profile.
struct Function {
    name: String,
    hash: String,
    lines: Vec<String>,
}

struct Profile {
    head: Vec<String>,
    functions: Vec<Function>,
}

/// The `llvm-profdata` of the toolchain, or the one LLVM_PROFDATA names where the toolchain has no
/// llvm-tools component: it must be of the same LLVM.
struct Tool(PathBuf);

impl Tool {
    fn find(named: Option<std::ffi::OsString>) -> Result<Self, Failed> {
        if let Some(path) = named {
            return Ok(Self(path.into()));
        }
        let rustc = |args: &[&str]| {
            let out = Command::new("rustc").args(args).output();
            let out = out.map_err(|error| format!("rustc: {error}"))?;
            Ok::<_, Failed>(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        };
        let about = rustc(&["-vV"])?;
        let host = about.lines().find_map(|line| line.strip_prefix("host: "));
        let mut path = PathBuf::from(rustc(&["--print", "sysroot"])?);
        path.extend([
            "lib",
            "rustlib",
            host.unwrap_or_default(),
            "bin",
            "llvm-profdata",
        ]);
        path.set_extension(std::env::consts::EXE_EXTENSION);
        Ok(Self(path))
    }

    fn merge(&self, how: &str, out: &str, file: &str) -> Result<(), Failed> {
        let mut run = Command::new(&self.0);
        let done = run.args(["merge", how, "-o", out, file]).status();
        let done = done.map_err(|error| format!("{}: {error}", self.0.display()))?;
        if done.success() {
            Ok(())
        } else {
            Err(format!("llvm-profdata could not read {file}"))
        }
    }

    fn read(&self, file: &str) -> Result<Profile, Failed> {
        let path = format!("{file}.rekey.proftext");
        self.merge("--text", &path, file)?;
        let text = fs::read_to_string(&path);
        fs::remove_file(&path).map_err(|error| format!("{path}: {error}"))?;
        Ok(profile(&text.map_err(|error| format!("{path}: {error}"))?))
    }
}

/// A profile in its text form.
fn profile(text: &str) -> Profile {
    let mut lines = text.lines().peekable();
    let mut head = Vec::new();
    // The header can hold bare numbers: with `:temporal_prof_traces`, their count and the size of
    // the stream. No function is named by digits alone.
    let own = |line: &&str| {
        line.is_empty() || line.starts_with(['#', ':']) || line.bytes().all(|b| b.is_ascii_digit())
    };
    while let Some(line) = lines.next_if(own) {
        head.extend((!line.is_empty()).then(|| line.to_owned()));
    }
    let mut functions = Vec::new();
    while let Some(name) = lines.next() {
        if name.is_empty() {
            continue;
        }
        let mut body = Vec::new();
        while let Some(line) = lines.next_if(|line| !line.is_empty()) {
            body.push(line.to_owned());
        }
        let hash = body.iter().position(|line| line == "# Func Hash:");
        let hash = hash.and_then(|at| body.get(at + 1)).cloned();
        functions.push(Function {
            name: name.into(),
            hash: hash.unwrap_or_default(),
            lines: body,
        });
    }
    Profile { head, functions }
}

const MACHO: u32 = 0xfeed_facf;

fn whole<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn small(bytes: &[u8], at: usize) -> Option<usize> {
    whole(bytes, at).map(|own| usize::from(u16::from_le_bytes(own)))
}

fn word(bytes: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(whole(bytes, at)?)).ok()
}

fn long(bytes: &[u8], at: usize) -> Option<u64> {
    whole(bytes, at).map(u64::from_le_bytes)
}

fn is_exe(bytes: &[u8]) -> bool {
    bytes.starts_with(b"MZ") || bytes.starts_with(&MACHO.to_le_bytes())
}

/// The names and the records of functions that LLVM leaves in an instrumented exe: in `.lprfn` and,
/// merged by the Windows runtime, `.data`, or in `__llvm_prf_names` and `__llvm_prf_data`.
fn sections(exe: &[u8]) -> Option<(&[u8], &[u8])> {
    let named = |at: usize, size: usize| exe.get(at..at + size)?.split(|b| *b == 0).next();
    let (mut names, mut data) = (None, None);
    if exe.starts_with(b"MZ") {
        let pe = word(exe, 0x3c)?;
        let first = pe + 24 + small(exe, pe + 20)?;
        for at in (0..small(exe, pe + 6)?).map(|index| first + index * 40) {
            let size = word(exe, at + 8)?.min(word(exe, at + 16)?);
            let from = word(exe, at + 20)?;
            match named(at, 8)? {
                b".lprfn" => names = exe.get(from..from + size),
                b".data" => data = exe.get(from..from + size),
                _ => {}
            }
        }
        return names.zip(data);
    }
    let mut command = 32;
    for _ in 0..word(exe, 16)? {
        // LC_SEGMENT_64
        if word(exe, command)? == 0x19 {
            for at in (0..word(exe, command + 64)?).map(|index| command + 72 + index * 80) {
                let size = usize::try_from(long(exe, at + 40)?).ok()?;
                let from = word(exe, at + 48)?;
                match named(at, 16)? {
                    b"__llvm_prf_names" => names = exe.get(from..from + size),
                    b"__llvm_prf_data" => data = exe.get(from..from + size),
                    _ => {}
                }
            }
        }
        command += word(exe, command + 4)?;
    }
    names.zip(data)
}

/// The names of a section of them: blocks with their size, their compressed one (0 when it is not),
/// and the names between bytes 1.
fn names(mut section: &[u8]) -> Result<Vec<String>, Failed> {
    fn size(section: &mut &[u8]) -> Option<usize> {
        let mut value = 0;
        for by in (0..=28).step_by(7) {
            let (byte, rest) = section.split_first()?;
            *section = rest;
            value |= usize::from(byte & 0x7f) << by;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    let mut all = Vec::new();
    while let Some(first) = section.first() {
        if *first == 0 {
            section = &section[1..];
            continue;
        }
        let sizes = size(&mut section).zip(size(&mut section));
        let (plain, packed) = sizes.ok_or("the profile names are cut")?;
        let length = if packed == 0 { plain } else { packed };
        let (block, rest) = section
            .split_at_checked(length)
            .ok_or("the profile names are cut")?;
        section = rest;
        let text = if packed == 0 {
            block.to_vec()
        } else {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(block, plain)
                .map_err(|error| format!("the profile names: {error}"))?
        };
        let text = String::from_utf8_lossy(&text);
        all.extend(text.split('\u{1}').map(str::to_owned));
    }
    Ok(all)
}

/// The functions of an instrumented build, from the file itself: a record starts with the MD5 of
/// the function's name, then has its control-flow hash.
fn functions(exe: &[u8], file: &str) -> Result<Profile, Failed> {
    let (section, data) = sections(exe).ok_or_else(|| {
        format!("{file} has no profile names section: it is not an instrumented build")
    })?;
    let mut by_sum = HashMap::new();
    for name in names(section)? {
        let sum = long(&Md5::digest(name.as_bytes()), 0).unwrap_or_default();
        by_sum.insert(sum, name);
    }
    let mut functions = Vec::new();
    for at in (0..data.len()).step_by(8) {
        let Some(hash) = long(data, at + 8) else {
            break;
        };
        let name = long(data, at).and_then(|sum| by_sum.remove(&sum));
        functions.extend(name.map(|name| Function {
            name,
            hash: hash.to_string(),
            lines: vec![],
        }));
    }
    Ok(Profile {
        head: vec![],
        functions,
    })
}

/// The hashes that each crate has in a build, in the order they are met, and how many names were
/// not understood.
struct Crates(Vec<String>, HashMap<String, Vec<String>>, usize);

impl Crates {
    fn of(functions: &[Function]) -> Self {
        let mut own = Self(vec![], HashMap::new(), 0);
        for function in functions {
            let Ok(found) = symbols::crates(&function.name) else {
                own.2 += 1;
                continue;
            };
            for (name, digits) in found {
                let seen = own.1.entry(name.clone()).or_insert_with(|| {
                    own.0.push(name);
                    vec![]
                });
                if !seen.contains(&digits) {
                    seen.push(digits);
                }
            }
        }
        own
    }
}

type Renamed = HashMap<(String, String), String>;

/// What the hash of each crate became, and the crates that could not be told apart.
fn renamed(
    old: &[Function],
    before: &Crates,
    after: &Crates,
    new: &HashMap<&str, &str>,
) -> (Renamed, Vec<String>) {
    let (mut map, mut open, mut unsure) = (Renamed::new(), Vec::new(), Vec::new());
    // A hash on both sides is the same crate built the same way. Of what is left on each side of a
    // crate's name, one of each is the crate before and after.
    for name in &before.0 {
        let (was, is) = (
            &before.1[name],
            after.1.get(name).map_or(&[][..], Vec::as_slice),
        );
        let without = |own: &[String], other: &[String]| {
            let left = own.iter().filter(|digits| !other.contains(digits));
            left.cloned().collect::<Vec<_>>()
        };
        let (gone, came) = (without(was, is), without(is, was));
        match (&gone[..], &came[..]) {
            ([gone], [came]) => {
                map.insert((name.clone(), gone.clone()), came.clone());
            }
            ([], _) | (_, []) => {}
            _ => open.push((name, gone, came)),
        }
    }
    // One name, several crates that all changed (a package's library and its program share a name):
    // each old hash goes to the new one with which most of its functions are in the new build.
    for (name, gone, mut came) in open {
        for digits in gone {
            let users = old.iter().filter(|own| {
                own.name.contains(name.as_str())
                    && symbols::crates(&own.name).is_ok_and(|found| {
                        found.iter().any(|(own, its)| own == name && *its == digits)
                    })
            });
            let users = users.collect::<Vec<_>>();
            let score = |to: &String| {
                let lookup = |own: &str, its: &str| {
                    if own == name {
                        return (its == digits).then(|| to.clone());
                    }
                    map.get(&(own.to_owned(), its.to_owned())).cloned()
                };
                let found = users.iter().filter(|own| {
                    symbols::rename(&own.name, &lookup)
                        .is_ok_and(|own| new.contains_key(own.as_str()))
                });
                found.count()
            };
            let mut scores = came
                .iter()
                .map(|to| (score(to), to.clone()))
                .collect::<Vec<_>>();
            scores.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
            match scores.into_iter().next() {
                Some((count, to)) if count * 2 > users.len() => {
                    came.retain(|own| *own != to);
                    map.insert((name.clone(), digits), to);
                }
                best => unsure.push(format!(
                    "{name} {digits}: {} functions, best match {}",
                    users.len(),
                    best.map_or(0, |(count, _)| count)
                )),
            }
        }
    }
    (map, unsure)
}

const OPTIONS: [&str; 9] = [
    "counts",
    "names",
    "out",
    "old-names",
    "stamp",
    "commit",
    "rune",
    "min-kept",
    "report",
];

pub fn run(args: &[String]) -> Result<ExitCode, Failed> {
    let mut options = HashMap::new();
    for pair in args.chunks(2) {
        let name = pair[0]
            .strip_prefix("--")
            .filter(|name| OPTIONS.contains(name));
        let Some((name, value)) = name.zip(pair.get(1)) else {
            return Err(USAGE.into());
        };
        options.insert(name, value.as_str());
    }
    let option = |name: &str| options.get(name).copied();
    let needed = option("counts").zip(option("names")).zip(option("out"));
    let ((counts, names), out) = needed.ok_or(USAGE)?;
    let least = option("min-kept").unwrap_or("0");
    let least = least
        .parse::<f64>()
        .map_err(|_| format!("--min-kept {least} is no number"))?;

    let tool = Tool::find(std::env::vars_os().find_map(|(name, value)| {
        (name == "LLVM_PROFDATA" && !value.is_empty()).then_some(value)
    }))?;
    let any = |file: &str| {
        let bytes = fs::read(file).map_err(|error| format!("{file}: {error}"))?;
        if is_exe(&bytes) {
            functions(&bytes, file)
        } else {
            tool.read(file)
        }
    };
    let old = tool.read(counts)?;
    let now = any(names)?;
    let list = option("old-names").map(any).transpose()?;
    let list = list.as_ref().map_or(&old.functions, |own| &own.functions);
    let (before, after) = (Crates::of(list), Crates::of(&now.functions));
    let new = now.functions.iter();
    let new = new
        .map(|own| (own.name.as_str(), own.hash.as_str()))
        .collect::<HashMap<_, _>>();
    let (map, unsure) = renamed(list, &before, &after, &new);
    let lookup = |name: &str, digits: &str| map.get(&(name.to_owned(), digits.to_owned())).cloned();

    let (mut kept, mut changed_name, mut gone, mut changed, mut unread) = (0, 0, 0, 0, 0);
    let mut lines = old.head.clone();
    lines.push(String::new());
    for own in &old.functions {
        let Ok(name) = symbols::rename(&own.name, &lookup) else {
            unread += 1;
            continue;
        };
        match new.get(name.as_str()) {
            None => gone += 1,
            Some(hash) if *hash != own.hash => changed += 1,
            Some(_) => {
                kept += 1;
                changed_name += usize::from(name != own.name);
                lines.push(name);
                // The targets of an indirect call are names too (`<name>:<count>`).
                let mut indirect = false;
                for line in &own.lines {
                    if line.starts_with("# ValueKind = ") {
                        indirect = line.contains("IPVK_IndirectCallTarget");
                    }
                    let target = line
                        .rsplit_once(':')
                        .filter(|_| indirect && !line.starts_with('#'));
                    let target = target.and_then(|(name, count)| {
                        let name = symbols::rename(name, &lookup).ok()?;
                        Some(format!("{name}:{count}"))
                    });
                    lines.push(target.unwrap_or_else(|| line.clone()));
                }
                lines.push(String::new());
            }
        }
    }
    let all = old.functions.len();
    let report = json!({
        "counts": counts, "names": names, "out": out,
        "crates_rekeyed": map.len(), "crates_ambiguous": unsure,
        "new_build_functions": now.functions.len(),
        "unparsed_names": { "old": before.2, "new": after.2 },
        "functions": all, "kept": kept, "renamed": changed_name,
        "no_such_function": gone, "code_changed": changed, "unparsed": unread,
    });
    let report = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
    let write =
        |path: &str, text: &str| fs::write(path, text).map_err(|error| format!("{path}: {error}"));
    if let Some(path) = option("report") {
        write(path, &report)?;
    }
    println!("{report}");
    let share = if all == 0 {
        0.0
    } else {
        f64::from(kept) / all as f64 * 100.0
    };
    if share < least {
        eprintln!(
            "pgo-rekey: only {share:.1} % of the functions keep their counts (--min-kept {least}): the code moved too far, train again"
        );
        return Ok(ExitCode::FAILURE);
    }
    let text = format!("{out}.proftext");
    write(&text, &lines.join("\n"))?;
    let merged = tool.merge("--sparse", out, &text);
    fs::remove_file(&text).map_err(|error| format!("{text}: {error}"))?;
    merged?;
    if let Some(stamp) = option("stamp") {
        let old = fs::read_to_string(stamp).map_err(|error| format!("{stamp}: {error}"))?;
        let ours = re!(r"^(commit|rune|Total functions:|re-keyed:) ");
        let mut lines = Vec::new();
        lines.extend(option("commit").map(|commit| format!("commit {commit}")));
        lines.extend(option("rune").map(|rune| format!("rune {rune}")));
        let others = old
            .lines()
            .filter(|line| !line.is_empty() && !ours.is_match(line));
        lines.extend(others.map(str::to_owned));
        lines.push(format!("Total functions: {kept}"));
        lines.push(format!("re-keyed: {kept} of {all} functions kept, {changed} dropped (their code changed), {gone} gone\n"));
        write(stamp, &lines.join("\n"))?;
    }
    Ok(ExitCode::SUCCESS)
}
