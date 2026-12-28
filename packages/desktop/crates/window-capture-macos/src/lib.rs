//! Captures the frontmost window of another app: its image, and the text it exposes to assistive
//! technologies. Then [`control`]: using an app for the user, inside that app alone.
#![cfg(target_os = "macos")]

pub mod apps;
pub mod control;
pub mod keys;
mod text;
mod windows;

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

pub struct Capture {
    pub app: String,
    /// Empty when the window has no title.
    pub title: String,
    pub png: Vec<u8>,
    /// `None` without the Accessibility permission; empty when the app exposes no text.
    pub text: Option<String>,
}

#[derive(Debug)]
pub enum Error {
    /// The Screen Recording permission is missing.
    NotAllowed,
    /// No other app shows a window.
    NoWindow,
    /// macOS refused the image, or the window closed meanwhile.
    Image(String),
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

/// Whether macOS lets this app capture other apps' windows. Never prompts.
pub fn screen_allowed() -> bool {
    // SAFETY: takes no argument and only reads this process's permission.
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub use text::{allowed as text_allowed, request as request_text};

/// Blocks for up to a few seconds: call it off the main thread, before this app comes forward.
pub fn front_window() -> Result<Capture, Error> {
    // `screencapture` would ask for the permission itself, at a moment nobody expects.
    if !screen_allowed() {
        return Err(Error::NotAllowed);
    }
    let window = windows::front(std::process::id()).ok_or(Error::NoWindow)?;
    let png = image(window.id)?;
    let read = text::allowed().then(|| text::read(&window));
    let (title, text) = match read {
        Some(read) => (window.title.or(read.title), Some(read.text)),
        None => (window.title, None),
    };
    Ok(Capture { app: window.app, title: title.unwrap_or_default(), png, text })
}

/// `screencapture` is Apple's supported way to image one window on every macOS version. It runs
/// under this app's own Screen Recording permission.
fn image(window: u32) -> Result<Vec<u8>, Error> {
    let folder = Folder::new().map_err(|err| Error::Image(err.to_string()))?;
    let file = folder.0.join("window.png");
    let output = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-o", "-t", "png", &format!("-l{window}")])
        .arg(&file)
        .output()
        .map_err(|err| Error::Image(err.to_string()))?;
    match fs::read(&file) {
        Ok(png) if output.status.success() && !png.is_empty() => Ok(png),
        _ => Err(Error::Image(String::from_utf8_lossy(&output.stderr).trim().to_owned())),
    }
}

/// The same image `width` pixels wide, as a JPEG.
fn smaller(png: &[u8], width: u32, quality: &str) -> Option<Vec<u8>> {
    let folder = Folder::new().ok()?;
    let (from, to) = (folder.0.join("window.png"), folder.0.join("window.jpg"));
    fs::write(&from, png).ok()?;
    let output = Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg", "-s", "formatOptions", quality, "--resampleWidth", &width.to_string()])
        .arg(&from)
        .arg("--out")
        .arg(&to)
        .output()
        .ok()?;
    fs::read(&to).ok().filter(|jpeg| output.status.success() && !jpeg.is_empty())
}

/// A private folder for one capture, removed with everything in it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("arc-capture-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        remove(&path);
        // Fails if anything still stands there, so the image never lands in someone else's folder.
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

fn remove(path: &Path) {
    // Nothing to do when it is already gone; macOS empties the temporary folder in any case.
    fs::remove_dir_all(path).ok();
}
