//! How long Rust files are. A file above the hard limit needs a ceiling in the list, and ceilings
//! only go down.
use super::{Ratchet, Report, listed};
use crate::{
    repo::{Failed, Repo},
    scan::count_lines,
};
use std::collections::BTreeMap;

pub const SOFT: usize = 800;
const HARD: usize = 1500;
const LIST: &str = "scripts/file-size-exceptions.txt";

pub fn check(repo: &Repo, args: &[String]) -> Result<Report, Failed> {
    let options = Ratchet::read(args)?;
    let mut ceilings = BTreeMap::new();
    for line in listed(repo, LIST)? {
        let mut words = line.split_whitespace();
        if let (Some(path), Some(limit)) = (words.next(), words.next()) {
            let limit = limit
                .parse::<usize>()
                .map_err(|_| format!("{LIST}: {line}"))?;
            ceilings.insert(path.to_owned(), limit);
        }
    }
    let long = repo
        .sources
        .iter()
        .map(|own| (count_lines(&own.text), own.path.as_str()));
    let mut long = long.filter(|(lines, _)| *lines > SOFT).collect::<Vec<_>>();
    long.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let mut report = Report::default();
    let (mut hard, mut errors) = (0, 0);
    for (lines, path) in &long {
        let limit = ceilings.get(*path).copied().unwrap_or(HARD);
        hard += usize::from(*lines > HARD);
        let line = match lines {
            _ if *lines > limit => {
                errors += 1;
                format!("{lines:>6}  ERROR  {path} (limit {limit})")
            }
            _ if *lines > HARD => format!("{lines:>6}  warn   {path} (exception, ceiling {limit})"),
            _ => format!("{lines:>6}  warn   {path}"),
        };
        report.say(line);
    }
    let warnings = long.len() - errors;
    report.say(format!(
        "over {SOFT}: {}, over {HARD}: {hard}, errors: {errors}, warnings: {warnings}",
        long.len()
    ));
    report.failed = errors > 0 && !options.warn_only;
    if !options.update {
        return Ok(report);
    }
    let mut kept = BTreeMap::new();
    for (lines, path) in long.into_iter().filter(|(lines, _)| *lines > HARD) {
        match ceilings.get(path) {
            _ if options.raise => kept.insert(path, lines),
            Some(old) => kept.insert(path, lines.min(*old)),
            None => {
                report.say(format!(
                    "not listing new oversized file {path} ({lines}); use --allow-raise"
                ));
                None
            }
        };
    }
    let mut text = format!(
        "# <path> <ceiling>: line ceilings for files above {HARD}. Ceilings only go down.\n# Refresh with scripts/file-size.sh --update-exceptions.\n"
    );
    text.extend(kept.iter().map(|(path, lines)| format!("{path} {lines}\n")));
    repo.write(LIST, &text)?;
    report.say(format!("wrote {LIST} ({} entries)", kept.len()));
    report.failed = false;
    Ok(report)
}
