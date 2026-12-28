//! `measure launch` and `measure size`: one build, or two of them compared.
//!
//! A launch runs in a throwaway home, with nothing of the profile of whoever measures, and is timed
//! by the marks the app writes itself (`--launch-trace`, from the creation of its process). Two
//! builds launch in turn, so that what else the machine does weighs on both.
use crate::repo::Failed;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MARKS: [&str; 5] = [
    "main.entered",
    "window.created",
    "frame.first.presented",
    "input.ready",
    "content.live",
];
/// Longer than the app itself waits for a server that never answers.
const PATIENCE: Duration = Duration::from_secs(40);
const USAGE: &str =
    "usage: dev-tools measure launch <build> [other build] [--runs <n>] [--first] [--server <url>]
       dev-tools measure size <build> [other build]
A build is an .app or an executable. --first: each launch is the first of a new profile.";

/// The executable of a macOS bundle, or the file itself.
fn executable(build: &Path) -> Result<PathBuf, Failed> {
    if build.is_file() {
        return build
            .canonicalize()
            .map_err(|error| format!("{}: {error}", build.display()));
    }
    let plist = build.join("Contents/Info.plist");
    let text =
        fs::read_to_string(&plist).map_err(|error| format!("{}: {error}", plist.display()))?;
    let name = text
        .split_once("<key>CFBundleExecutable</key>")
        .and_then(|(_, rest)| rest.split_once("<string>"))
        .and_then(|(_, rest)| rest.split_once("</string>"));
    let (name, _) = name.ok_or_else(|| format!("{}: no CFBundleExecutable", plist.display()))?;
    let own = build.join("Contents/MacOS").join(name.trim());
    own.canonicalize()
        .map_err(|error| format!("{}: {error}", own.display()))
}

/// A folder of this run, removed with it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Result<Self, Failed> {
        let own =
            std::env::temp_dir().join(format!("arccode-measure-{}-{name}", std::process::id()));
        fs::create_dir_all(&own).map_err(|error| format!("{}: {error}", own.display()))?;
        Ok(Self(own))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("{} stays: {error}", self.0.display());
        }
    }
}

/// One launch in `home`, and its marks in nanoseconds.
fn launch(exe: &Path, home: &Path, server: &str) -> Result<Value, Failed> {
    let trace = home.join("trace.jsonl");
    let mut run = Command::new(exe);
    run.env_clear()
        .args([
            "--server",
            server,
            "--launch-trace-quit",
            "300",
            "--launch-trace",
        ])
        .arg(&trace)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("RUNE_DIRS_ROOT", home)
        .env("OPENCODE_RUNE_HOME", home)
        .env("OPENCODE_RUNE_OTEL", "0")
        .env("OPENCODE_SERVER_PASSWORD", "measure")
        .env("OPENCODE_BROWSER_MOCK_KEYCHAIN", "1")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for (name, dir) in [
        ("HOME", "home"),
        ("USERPROFILE", "home"),
        ("APPDATA", "home/AppData/Roaming"),
        ("LOCALAPPDATA", "home/AppData/Local"),
        ("TMPDIR", "tmp"),
        ("TEMP", "tmp"),
        ("TMP", "tmp"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
    ] {
        let dir = home.join(dir);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        run.env(name, dir);
    }
    // What a window needs from the system, and that holds nothing of the user.
    for name in [
        "SystemRoot",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
    ] {
        if let Some(own) = std::env::var_os(name) {
            run.env(name, own);
        }
    }
    let mut child = run
        .spawn()
        .map_err(|error| format!("{}: {error}", exe.display()))?;
    let end = Instant::now() + PATIENCE;
    while child
        .try_wait()
        .map_err(|error| error.to_string())?
        .is_none()
    {
        if Instant::now() > end {
            child.kill().map_err(|error| error.to_string())?;
            child.wait().map_err(|error| error.to_string())?;
            return Err(format!("{}: still open after {PATIENCE:?}", exe.display()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = fs::read_to_string(&trace)
        .map_err(|_| format!("{}: the launch left no trace", exe.display()))?;
    let last = text.lines().last().unwrap_or_default();
    let mut line = serde_json::from_str::<Value>(last).map_err(|error| error.to_string())?;
    Ok(line["marks_ns"].take())
}

/// The middle of sorted numbers.
fn median(own: &[f64]) -> f64 {
    let half = own.len() / 2;
    match own.len() {
        0 => f64::NAN,
        count if count % 2 == 1 => own[half],
        _ => f64::midpoint(own[half - 1], own[half]),
    }
}

/// The range that holds the median 95 times in 100: the ranks of a sign test.
fn range(own: &[f64]) -> (f64, f64) {
    let count = own.len() as f64;
    let spread = 0.98 * count.sqrt();
    let low = (count / 2.0 - spread).floor().max(0.0) as usize;
    let high = own.len().saturating_sub(1 + low);
    let at = |rank: usize| own.get(rank).copied().unwrap_or(f64::NAN);
    (at(low), at(high))
}

fn sorted(mut own: Vec<f64>) -> Vec<f64> {
    own.sort_by(f64::total_cmp);
    own
}

/// What a series of differences says, from at least six pairs.
fn verdict(low: f64, high: f64, pairs: usize) -> &'static str {
    match () {
        () if pairs < 6 => "too few launches to tell",
        () if high < 0.0 => "faster",
        () if low > 0.0 => "slower",
        () => "no difference seen",
    }
}

fn times(builds: &[PathBuf], runs: usize, first: bool, server: &str) -> Result<(), Failed> {
    let mut series = vec![Vec::with_capacity(runs); builds.len()];
    let homes = Scratch::new("profiles")?;
    if !first {
        // A profile is made by its first launch, which is not counted.
        for (at, exe) in builds.iter().enumerate() {
            launch(exe, &homes.0.join(at.to_string()), server)?;
        }
    }
    for turn in 0..runs {
        for step in 0..builds.len() {
            // One pair starts with a build, the next with the other.
            let at = (turn + step) % builds.len();
            let marks = if first {
                let own = Scratch::new(&format!("{turn}-{at}"))?;
                launch(&builds[at], &own.0, server)?
            } else {
                launch(&builds[at], &homes.0.join(at.to_string()), server)?
            };
            series[at].push(marks);
        }
    }
    let read = |at: usize, mark: &str| {
        let all = series[at].iter().map(|own| own[mark].as_f64());
        all.map(|own| own.map(|ns| ns / 1e6)).collect::<Vec<_>>()
    };
    println!(
        "{runs} launches of each build, in milliseconds from the start of the process: median (lowest to highest)"
    );
    for mark in MARKS {
        let all = (0..builds.len())
            .map(|at| read(at, mark))
            .collect::<Vec<_>>();
        let mut line = format!("{mark:<22}");
        for own in &all {
            let own = sorted(own.iter().flatten().copied().collect());
            match (own.first(), own.last()) {
                (Some(low), Some(high)) => {
                    line.push_str(&format!("  {:>7.1} ({low:.1} to {high:.1})", median(&own)));
                }
                _ => line.push_str("  not reached"),
            }
            if !own.is_empty() && own.len() < runs {
                line.push_str(&format!(" in {} launches only", own.len()));
            }
        }
        if let [base, other] = all.as_slice() {
            let pairs = base.iter().zip(other);
            let gaps = sorted(pairs.filter_map(|(a, b)| Some((*b)? - (*a)?)).collect());
            if !gaps.is_empty() {
                let (low, high) = range(&gaps);
                let says = verdict(low, high, gaps.len());
                let middle = median(&gaps);
                line.push_str(&format!("  {middle:+.1} ({low:+.1} to {high:+.1}), {says}"));
            }
        }
        println!("{line}");
    }
    Ok(())
}

/// The bytes of a file or folder, links left aside.
fn weight(own: &Path) -> Result<u64, Failed> {
    let failed = |error: std::io::Error| format!("{}: {error}", own.display());
    let meta = own.symlink_metadata().map_err(failed)?;
    if !meta.is_dir() {
        return Ok(if meta.is_file() { meta.len() } else { 0 });
    }
    let entries = fs::read_dir(own).map_err(failed)?;
    entries
        .map(|entry| weight(&entry.map_err(failed)?.path()))
        .sum()
}

/// The parts of a build that are worth following, by name.
fn parts(build: &Path) -> Result<Vec<(String, u64)>, Failed> {
    let mut all = vec![("everything".to_owned(), weight(build)?)];
    let programs = build.join("Contents/MacOS");
    if programs.is_dir() {
        let entries = fs::read_dir(&programs).map_err(|error| error.to_string())?;
        let mut own = entries
            .map(|entry| {
                let entry = entry.map_err(|error| error.to_string())?;
                let name = entry.file_name().to_string_lossy().into_owned();
                Ok((name, weight(&entry.path())?))
            })
            .collect::<Result<Vec<_>, Failed>>()?;
        own.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
        all.extend(own);
    }
    Ok(all)
}

fn sizes(builds: &[PathBuf]) -> Result<(), Failed> {
    let all = builds
        .iter()
        .map(|build| parts(build))
        .collect::<Result<Vec<_>, _>>()?;
    let mut names = Vec::new();
    for (name, _) in all.iter().flatten() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    for name in names {
        let own = all.iter().map(|parts| {
            let found = parts.iter().find(|(part, _)| part == name);
            found.map(|(_, bytes)| *bytes)
        });
        let own = own.collect::<Vec<_>>();
        let mut line = format!("{name:<26}");
        for bytes in &own {
            match bytes {
                Some(bytes) => line.push_str(&format!("  {bytes:>12}")),
                None => line.push_str("             -"),
            }
        }
        if let [Some(base), Some(other)] = own.as_slice() {
            let gap = i128::from(*other) - i128::from(*base);
            line.push_str(&format!("  {gap:+} bytes"));
        }
        println!("{line}");
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<(), Failed> {
    let (what, rest) = args.split_first().ok_or(USAGE)?;
    let (mut builds, mut runs, mut first) = (Vec::new(), 20, false);
    // Nobody listens there: the app shows its window without a server.
    let mut server = "http://127.0.0.1:9".to_owned();
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--first" => first = true,
            "--runs" => {
                let own = rest.next().ok_or(USAGE)?;
                runs = own.parse().map_err(|error| format!("{own}: {error}"))?;
            }
            "--server" => server.clone_from(rest.next().ok_or(USAGE)?),
            own if own.starts_with('-') => return Err(USAGE.into()),
            own => builds.push(PathBuf::from(own)),
        }
    }
    if builds.is_empty() || builds.len() > 2 || runs == 0 {
        return Err(USAGE.into());
    }
    match what.as_str() {
        "launch" => {
            let own = builds.iter().map(|build| executable(build));
            times(&own.collect::<Result<Vec<_>, _>>()?, runs, first, &server)
        }
        "size" => sizes(&builds),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_median_and_its_range() {
        assert!(median(&[]).is_nan());
        assert_eq!(median(&[1.0, 2.0, 9.0]).to_bits(), 2f64.to_bits());
        assert_eq!(median(&[1.0, 2.0, 4.0, 9.0]).to_bits(), 3f64.to_bits());
        let own = (0..20).map(f64::from).collect::<Vec<_>>();
        assert_eq!(range(&own), (5.0, 14.0));
        assert_eq!(range(&[3.0]), (3.0, 3.0));
    }

    #[test]
    fn a_verdict_needs_launches_and_a_clear_side() {
        assert_eq!(verdict(-3.0, -1.0, 3), "too few launches to tell");
        assert_eq!(verdict(-3.0, -1.0, 20), "faster");
        assert_eq!(verdict(1.0, 2.0, 20), "slower");
        assert_eq!(verdict(-1.0, 2.0, 20), "no difference seen");
    }
}
