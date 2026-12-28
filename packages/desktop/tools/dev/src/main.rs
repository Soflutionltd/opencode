//! `cargo run -p opencode-dev-tools -- <command>`, from the desktop workspace. The scripts of
//! `scripts/` call it.

#![forbid(unsafe_code)]

mod checks;
mod plugin;
mod rekey;
mod repo;
mod scan;
mod symbols;

use std::{path::PathBuf, process::ExitCode};

/// The desktop workspace, where every command runs.
fn root() -> Result<PathBuf, repo::Failed> {
    let here = std::env::current_dir().map_err(|error| error.to_string())?;
    let found = here
        .ancestors()
        .find(|dir| dir.join("tools/dev/Cargo.toml").is_file());
    let found = found.ok_or("run this inside the desktop workspace")?;
    Ok(found.to_path_buf())
}

/// The workspace this program was built from, for the commands that run in any folder.
fn home() -> PathBuf {
    let own = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    own.ancestors().nth(2).unwrap_or(own).to_path_buf()
}

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let done = match args.split_first() {
        Some((name, rest)) if name == "check" => checks::run(rest),
        Some((name, [from])) if name == "records" => checks::records(from),
        Some((name, rest)) if name == "new-plugin" => plugin::run(rest),
        Some((name, rest)) if name == "pgo-rekey" => rekey::run(rest),
        _ => Err("usage: dev-tools check [name] [options] | records <kept.json> | new-plugin <name> | pgo-rekey <options>".into()),
    };
    done.unwrap_or_else(|error| {
        eprintln!("{error}");
        ExitCode::from(2)
    })
}
