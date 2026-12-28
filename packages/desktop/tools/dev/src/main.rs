//! `cargo run -p opencode-dev-tools -- <command>`, from the desktop workspace. The scripts of
//! `scripts/` call it.

#![forbid(unsafe_code)]

mod cargo_config;
mod checks;
mod fixture;
#[cfg(all(test, target_os = "macos"))]
mod mac_apps;
mod measure;
mod plugin;
mod rekey;
#[cfg(target_os = "macos")]
mod release;
mod repo;
mod scan;
mod serve;
mod symbols;
#[cfg(all(test, target_os = "macos"))]
mod voice_words;
mod web;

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

const USAGE: &str = "usage: dev-tools <command>
  check [name] [options]          checks the source of the repository
  records <kept.json>             writes the records of the plugins
  new-plugin <name>               starts a plugin
  pgo-rekey <options>             moves a profile to other names
  web <step>                      a step of the browser build
  release <app> <changelog> <out> [earlier releases]  prepares an update of ArcCode
  serve <folder> <port>           serves the packages of an engine on 127.0.0.1
  cargo-config <file> [--lines]   what a Cargo configuration says of sccache
  measure launch|size <build> [other build]  times launches, or weighs the files
  tab-fixture <file> [messages] [worktrees]  the conversations of perf/tab-switch.md";

fn done(own: Result<(), repo::Failed>) -> Result<ExitCode, repo::Failed> {
    own.map(|()| ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let done = match args.split_first() {
        Some((name, rest)) if name == "check" => checks::run(rest),
        Some((name, [from])) if name == "records" => checks::records(from),
        Some((name, rest)) if name == "new-plugin" => plugin::run(rest),
        Some((name, rest)) if name == "pgo-rekey" => rekey::run(rest),
        Some((name, rest)) if name == "web" => web::run(rest),
        Some((name, rest)) if name == "measure" => done(measure::run(rest)),
        Some((name, [root, port])) if name == "serve" => done(serve::packages(root.as_ref(), port)),
        #[cfg(target_os = "macos")]
        Some((name, [app, log, out, rest @ ..])) if name == "release" && rest.len() < 2 => {
            let earlier = rest.first().map(AsRef::as_ref);
            done(release::run(
                app.as_ref(),
                log.as_ref(),
                earlier,
                out.as_ref(),
            ))
        }
        Some((name, [config])) if name == "cargo-config" => {
            done(cargo_config::run(config.as_ref(), false))
        }
        Some((name, [config, lines])) if name == "cargo-config" && lines == "--lines" => {
            done(cargo_config::run(config.as_ref(), true))
        }
        Some((name, [out, rest @ ..])) if name == "tab-fixture" && rest.len() < 3 => {
            let or = |at: usize, own: &'static str| rest.get(at).map_or(own, String::as_str);
            done(fixture::run(out.as_ref(), or(0, "480"), or(1, "0")))
        }
        _ => Err(USAGE.into()),
    };
    done.unwrap_or_else(|error| {
        eprintln!("{error}");
        ExitCode::from(2)
    })
}
