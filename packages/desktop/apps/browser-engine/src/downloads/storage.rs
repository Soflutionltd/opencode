//! Ownership checks, path validation and cleanup for download directories.

use std::path::{Path, PathBuf};

use super::{DIR_NAME, ISOLATED_MARKER, MARKER};

/// Removes `profile`'s `opencode-page-downloads` folder only when it is not a symlink/reparse
/// point and holds our marker.
pub fn remove_owned(profile: &Path) {
    let dir = profile.join(DIR_NAME);
    if is_owned_dir(&dir, MARKER) {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Removes this engine's `<isolated_base>/pid-<pid>` folder when owned, then prunes empty base.
pub fn remove_owned_isolated(isolated_base: &Path, pid: u32) {
    let dir = isolated_base.join(format!("pid-{pid}"));
    if is_owned_dir(&dir, ISOLATED_MARKER) {
        let _ = std::fs::remove_dir_all(&dir);
    }
    if std::fs::symlink_metadata(isolated_base).is_ok_and(|m| m.is_dir() && !is_reparse_or_symlink(&m)) {
        let _ = std::fs::remove_dir(isolated_base);
    }
}

pub(super) fn sweep_dead_isolated(isolated_base: &Path) {
    if !std::fs::symlink_metadata(isolated_base).is_ok_and(|m| m.is_dir() && !is_reparse_or_symlink(&m)) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(isolated_base) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("pid-"))
            .and_then(|p| p.parse::<i32>().ok())
        else {
            continue;
        };
        if !entry.file_type().is_ok_and(|ft| ft.is_dir() && !ft.is_symlink()) {
            continue;
        }
        let path = entry.path();
        if is_owned_dir(&path, ISOLATED_MARKER) && crate::profile::is_pid_dead(&path, pid) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
    let _ = std::fs::remove_dir(isolated_base);
}

pub(super) fn create_owned_dir(dir: &Path, marker: &str) -> bool {
    match std::fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) else {
                return false;
            };
            if std::fs::create_dir_all(parent).is_err() || std::fs::create_dir(dir).is_err() {
                return false;
            }
        }
        Err(_) => return false,
    }
    restrict_dir_mode(dir);
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !is_reparse_or_symlink(&m)) {
        return false;
    }
    std::fs::write(dir.join(marker), b"").is_ok()
}

pub(super) fn ensure_safe_dir(dir: &Path) -> bool {
    match std::fs::symlink_metadata(dir) {
        Ok(m) => m.is_dir() && !is_reparse_or_symlink(&m),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::create_dir_all(dir).is_err() {
                return false;
            }
            restrict_dir_mode(dir);
            std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !is_reparse_or_symlink(&m))
        }
        Err(_) => false,
    }
}

pub(super) fn is_owned_dir(dir: &Path, marker: &str) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() || is_reparse_or_symlink(&meta) {
        return false;
    }
    let Ok(marker_meta) = std::fs::symlink_metadata(dir.join(marker)) else {
        return false;
    };
    marker_meta.is_file() && !is_reparse_or_symlink(&marker_meta)
}

pub(super) fn is_reparse_or_symlink(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if (meta.file_attributes() & 0x0400) != 0 {
            return true;
        }
    }
    false
}

#[cfg(unix)]
pub(super) fn restrict_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
pub(super) fn restrict_dir_mode(_path: &Path) {}

pub(super) fn strip_verbatim_prefix(canon: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let s = canon.to_str()?;
        if s.starts_with(r"\\?\UNC\") || s.starts_with(r"\\?\unc\") {
            return None;
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return Some(PathBuf::from(rest));
        }
        Some(canon.to_path_buf())
    }
    #[cfg(not(windows))]
    {
        Some(canon.to_path_buf())
    }
}

/// Canonicalizes `dir` if it exists; otherwise canonicalizes its existing parent and rejoins the leaf.
pub(super) fn normalize_root(dir: &Path) -> PathBuf {
    let raw = if let Ok(c) = std::fs::canonicalize(dir) {
        c
    } else if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name())
        && let Ok(c_parent) = std::fs::canonicalize(parent)
    {
        c_parent.join(name)
    } else {
        dir.to_path_buf()
    };
    strip_verbatim_prefix(&raw).unwrap_or(raw)
}

pub(super) fn path_within_os(candidate: &Path, root: &Path) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        let mut cand = candidate.components();
        for rc in root.components() {
            let Some(cc) = cand.next() else {
                return false;
            };
            if !cc
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&rc.as_os_str().to_string_lossy())
            {
                return false;
            }
        }
        true
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        candidate.starts_with(root)
    }
}

/// Removes a staged file and its own `<file_id>` folder (`<dir>/<tab>/<file_id>`).
pub(super) fn remove_file_folder(path: &str) {
    if path.is_empty() {
        return;
    }
    let path = Path::new(path);
    let _ = std::fs::remove_file(path);
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir(folder);
    }
}
