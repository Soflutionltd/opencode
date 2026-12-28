//! The steps of the browser build (scripts/web.ps1), in the order it takes them.
mod clock;
mod files;
mod i18n;
mod icons;
mod markup;
mod page;
mod script;
mod svg;
mod warm;

use crate::repo::Failed;
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "usage: dev-tools web <step>
  warm <app_bg.wasm> <warm.txt> [--keep-names]   adds the table of the functions to warm
  strip <chunk.wasm>...                          drops the names of split chunks
  manifest <split-manifest.json> <folder>        publishes it with what the files are now
  i18n <out folder>                              packs the messages of each language
  icons <rune-theme-opencode folder> <out folder>  exports the icons the module leaves out
  packs <staged folder> <index.json> <js_builtins.rs> <check|write> <sidecar> <wasm sha256> <out dir>
  page <built folder> [--playground]             writes the page, its scripts and its worker
  brotli <built folder>                          compresses what a static host serves
  clock [package]                                refuses the clocks a browser does not have
  serve <folder> <port> [<log file>]             serves the page on 127.0.0.1";

fn read(path: &Path) -> Result<Vec<u8>, Failed> {
    fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn text(path: &Path) -> Result<String, Failed> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), Failed> {
    fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
}

fn json(path: &Path) -> Result<serde_json::Value, Failed> {
    serde_json::from_str(&text(path)?).map_err(|error| format!("{}: {error}", path.display()))
}

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Every file under a folder, sorted.
fn walk(dir: &Path) -> Result<Vec<PathBuf>, Failed> {
    if !dir.is_dir() {
        return Ok(vec![]);
    }
    let failed = |error: std::io::Error| format!("{}: {error}", dir.display());
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        if path.is_dir() {
            found.extend(walk(&path)?);
        } else {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

pub fn run(args: &[String]) -> Result<ExitCode, Failed> {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args[..] {
        ["warm", module, list] => warm::run(module.as_ref(), list.as_ref(), false),
        ["warm", module, list, "--keep-names"] => warm::run(module.as_ref(), list.as_ref(), true),
        ["strip", ref chunks @ ..] => files::strip(chunks),
        ["manifest", from, folder] => files::manifest(from.as_ref(), folder.as_ref()),
        ["i18n", out] => i18n::run(out.as_ref()),
        ["icons", theme, out] => icons::run(theme.as_ref(), out.as_ref()),
        ["packs", staged, index, builtins, mode, sidecar, sum, out] => {
            let packs = files::packs(staged.as_ref(), index.as_ref(), builtins.as_ref())?;
            files::sidecar(&packs, mode, sidecar.as_ref(), sum, out)
        }
        ["page", folder] => page::run(folder.as_ref(), false),
        ["page", folder, "--playground"] => page::run(folder.as_ref(), true),
        ["brotli", folder] => files::brotli(folder.as_ref()),
        ["clock"] => return clock::run("opencode-web"),
        ["clock", package] => return clock::run(package),
        ["serve", folder, port] => crate::serve::page(folder.as_ref(), port, None),
        ["serve", folder, port, log] => {
            crate::serve::page(folder.as_ref(), port, Some(log.as_ref()))
        }
        _ => Err(USAGE.into()),
    }?;
    Ok(ExitCode::SUCCESS)
}
