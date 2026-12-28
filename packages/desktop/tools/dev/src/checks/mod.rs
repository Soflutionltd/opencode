//! What a change must respect, checked without compiling.
mod arch;
mod clip;
mod cursors;
mod engines;
mod lines;
mod motion;
mod prebaked;
mod private;
mod props;
mod shape;
mod sizes;
mod tables;
mod texts;

pub use prebaked::hash as fnv;

use crate::repo::{Failed, Repo};
use std::{process::ExitCode, time::Instant};

/// What a check says.
#[derive(Default)]
pub struct Report {
    lines: Vec<String>,
    failed: bool,
}

impl Report {
    fn say(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
    }

    fn error(&mut self, line: impl AsRef<str>) {
        self.say(format!("  ERROR  {}", line.as_ref()));
        self.failed = true;
    }

    /// Ends with the number of errors.
    fn count(mut self, name: &str, errors: usize) -> Self {
        self.say(format!("{name}: errors: {errors}"));
        self.failed |= errors > 0;
        self
    }
}

type Check = fn(&Repo, &[String]) -> Result<Report, Failed>;

const CHECKS: [(&str, Check); 14] = [
    ("arch-check", arch::check),
    ("file-size", sizes::check),
    ("folder-shape", shape::check),
    ("dialog-size", lines::dialogs),
    ("tables-check", tables::check),
    ("plugin-props", props::check),
    ("external-open", lines::opens),
    ("net-trust", lines::trust),
    ("engine-revision", engines::browser),
    ("office-engine-revision", engines::office),
    ("cursor-allow", cursors::check),
    ("text-clip", clip::check),
    ("private-strings", private::check),
    ("motion-check", motion::check),
];

/// Runs the check that is named, with its options, or all of them.
pub fn run(args: &[String]) -> Result<ExitCode, Failed> {
    let repo = Repo::open(crate::root()?)?;
    if let Some((name, options)) = args.split_first() {
        let check = CHECKS.iter().find(|(own, _)| own == name);
        let names = || CHECKS.map(|(name, _)| name).join(", ");
        let (_, check) =
            check.ok_or_else(|| format!("unknown check {name}; there are {}", names()))?;
        let report = check(&repo, options)?;
        report.lines.iter().for_each(|line| println!("{line}"));
        return Ok(ExitCode::from(u8::from(report.failed)));
    }
    let started = Instant::now();
    let repo = &repo;
    let reports = std::thread::scope(|scope| {
        let running = CHECKS.map(|(name, check)| (name, scope.spawn(move || check(repo, &[]))));
        running.map(|(name, work)| {
            let report = work.join().unwrap_or_else(|_| Err("it stopped".into()));
            (name, report)
        })
    });
    let mut failed = Vec::new();
    for (name, report) in reports {
        println!("==> {name}");
        let report = report.unwrap_or_else(|error| {
            let mut report = Report::default();
            report.error(error);
            report
        });
        report.lines.iter().for_each(|line| println!("{line}"));
        if report.failed {
            println!("  FAIL   {name}");
            failed.push(name);
        }
    }
    let (all, passed) = (CHECKS.len(), CHECKS.len() - failed.len());
    let time = started.elapsed().as_secs_f32();
    if failed.is_empty() {
        println!("guardrails: ok ({all}/{all} passed in {time:.1}s)");
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "guardrails: {passed}/{all} passed, failed: {} ({time:.1}s)",
        failed.join(", ")
    );
    Ok(ExitCode::FAILURE)
}

/// The lines of a list kept beside the scripts, without its comments.
fn listed(repo: &Repo, path: &str) -> Result<Vec<String>, Failed> {
    let text = repo.find(path)?.unwrap_or_default();
    let lines = text
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim());
    Ok(lines
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The options of a check that keeps ceilings.
#[derive(Default)]
struct Ratchet {
    warn_only: bool,
    update: bool,
    raise: bool,
}

impl Ratchet {
    fn read(args: &[String]) -> Result<Self, Failed> {
        let mut found = Self::default();
        for arg in args {
            match arg.as_str() {
                "--warn-only" => found.warn_only = true,
                "--update-exceptions" => found.update = true,
                "--allow-raise" => found.raise = true,
                _ => return Err(format!("unknown option: {arg}")),
            }
        }
        Ok(found)
    }
}

/// Brings the prepared records of the built-in plugins up to date.
pub fn records(from: &str) -> Result<ExitCode, Failed> {
    let repo = Repo::open(crate::root()?)?;
    let done = prebaked::update(&repo, from)?;
    println!("{} records replaced", done.len());
    done.iter().for_each(|line| println!("  {line}"));
    Ok(ExitCode::SUCCESS)
}
