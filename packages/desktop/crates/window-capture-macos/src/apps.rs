//! The apps of this Mac: finding one by name, opening it behind the others, and the ones no agent
//! may ever use.

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::bundle::CFBundle;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::propertylist;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use std::ffi::{OsStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// They hold passwords, run commands, or grant rights to other programs. An ID ending with a dot
/// stands for everything it starts.
const FORBIDDEN: &[&str] = &[
    "com.apple.passwords",
    "com.apple.keychainaccess",
    "com.localvault.",
    "com.1password.",
    "com.agilebits.",
    "com.bitwarden.",
    "com.dashlane.",
    "com.lastpass.",
    "com.nordpass.",
    "com.nordsec.nordpass",
    "com.callpod.",
    "com.keepersecurity.",
    "com.roboform.",
    "com.siber.",
    "com.strongbox.",
    "com.markmcguill.strongbox.",
    "com.outercorner.secrets",
    "in.sinew.enpass",
    "in.sinew.enpass-desktop",
    "me.proton.pass.",
    "org.keepassxc.",
    "org.keepassx.",
    "com.apple.terminal",
    "com.apple.scripteditor2",
    "com.apple.automator",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "com.github.wez.wezterm",
    "co.zeit.hyper",
    "dev.warp.",
    "dev.commandline.waveterm",
    "io.alacritty",
    "org.alacritty",
    "net.kovidgoyal.kitty",
    "org.tabby",
    "com.raphaelamorim.rio",
    "com.soflution.opencode.",
    "ai.opencode.",
    "com.apple.systempreferences",
    "com.apple.systemsettings",
    "com.apple.securityagent",
    "com.apple.localauthentication.",
    "com.apple.loginwindow",
    "com.apple.installer",
    "com.apple.usernotificationcenter",
    "com.apple.accessibility.",
    "com.apple.universalaccessauthwarn",
];

/// Whether no agent may use the app with this bundle ID, whatever the user answers.
pub fn forbidden(id: &str) -> bool {
    let id = id.to_lowercase();
    FORBIDDEN.iter().any(|own| match own.strip_suffix('.') {
        Some(stem) => id.strip_prefix(stem).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')),
        None => id == *own,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    /// As the user's language calls it.
    pub name: String,
    pub path: PathBuf,
}

unsafe extern "C" {
    fn CFLocaleCopyPreferredLanguages() -> CFArrayRef;
    fn CFBundleGetIdentifier(bundle: *const c_void) -> CFStringRef;
}

fn bundle(path: &Path) -> Option<CFBundle> {
    CFBundle::new(CFURL::from_path(path, true)?)
}

fn identifier(bundle: &CFBundle) -> Option<String> {
    // SAFETY: `bundle` is live, and the result is null or a string it keeps.
    let id = unsafe { CFBundleGetIdentifier(bundle.as_CFTypeRef()) };
    // SAFETY: non-null, not owned by the caller.
    (!id.is_null()).then(|| unsafe { CFString::wrap_under_get_rule(id) }.to_string())
}

/// The languages of the user, the preferred first, as folders name them: `fr_CA`, then `fr`.
fn languages() -> &'static [String] {
    static LANGUAGES: OnceLock<Vec<String>> = OnceLock::new();
    LANGUAGES.get_or_init(|| {
        // SAFETY: returns an owned array of strings.
        let list = unsafe { CFLocaleCopyPreferredLanguages() };
        if list.is_null() {
            return Vec::new();
        }
        // SAFETY: non-null and owned, see above.
        let list: CFArray<CFString> = unsafe { CFArray::wrap_under_create_rule(list) };
        list.iter()
            .flat_map(|own| {
                let own = own.to_string().replace('-', "_");
                let base = own.split('_').next().unwrap_or_default().to_owned();
                [own, base]
            })
            .collect()
    })
}

type Table = CFDictionary<CFString, CFType>;

fn table(file: &Path) -> Option<Table> {
    let data = CFData::from_buffer(&std::fs::read(file).ok()?);
    let (list, _) = propertylist::create_with_data(data, propertylist::kCFPropertyListImmutable).ok()?;
    // SAFETY: the list is a live object owned here, whose type is checked next.
    let list = unsafe { CFType::wrap_under_create_rule(list) };
    inner(&list)
}

fn inner(value: &CFType) -> Option<Table> {
    let table = value.downcast::<CFDictionary>()?;
    // SAFETY: the keys of a property list are strings, and its values Core Foundation objects.
    Some(unsafe { Table::wrap_under_get_rule(table.as_concrete_TypeRef()) })
}

/// The name of the app in the user's language. macOS answers in the language of the program that
/// asks, and ArcCode's own bundle names none.
fn local_name(app: &Path) -> Option<String> {
    let resources = app.join("Contents/Resources");
    let every = table(&resources.join("InfoPlist.loctable"));
    languages().iter().find_map(|language| {
        let own = every.as_ref().and_then(|every| inner(&*every.find(CFString::new(language))?));
        let own = own.or_else(|| table(&resources.join(format!("{language}.lproj/InfoPlist.strings"))))?;
        ["CFBundleDisplayName", "CFBundleName"].into_iter().find_map(|key| {
            let name = own.find(CFString::from_static_string(key))?.downcast::<CFString>()?.to_string();
            let name: String = name.chars().filter(|c| !c.is_control() && !('\u{200b}'..='\u{200f}').contains(c)).collect();
            (!name.trim().is_empty()).then(|| name.trim().to_owned())
        })
    })
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn target(path: &Path) -> Option<Target> {
    let bundle = bundle(path)?;
    let id = identifier(&bundle)?;
    let name = local_name(path).unwrap_or_else(|| stem(path));
    Some(Target { id, name, path: path.to_owned() })
}

/// Names compared without case, spaces or invisible marks.
fn plain(name: &str) -> String {
    let name = name.trim().strip_suffix(".app").unwrap_or(name);
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn installed() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities"]
        .iter()
        .map(PathBuf::from)
        .collect();
    folders.extend(std::env::home_dir().map(|home| home.join("Applications")));
    let mut apps: Vec<PathBuf> = folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension() == Some(OsStr::new("app")))
        .collect();
    apps.push("/System/Library/CoreServices/Finder.app".into());
    apps
}

/// The app called `wanted`: its name in any case, as the Finder or English calls it, its bundle ID,
/// or its path.
pub fn find(wanted: &str) -> Option<Target> {
    let wanted = wanted.trim();
    if wanted.starts_with('/') {
        // Only a real app: a link could name another one than it opens.
        return target(&Path::new(wanted).canonicalize().ok().filter(|path| path.extension() == Some(OsStr::new("app")))?);
    }
    let mut apps = installed();
    // One that runs from elsewhere, as a build under development does.
    apps.extend(pids().into_iter().filter_map(|pid| owner(&executable(pid)?)));
    let key = plain(wanted);
    if key.is_empty() {
        return None;
    }
    if let Some(path) = apps.iter().find(|path| plain(&stem(path)) == key) {
        return target(path);
    }
    apps.iter().filter_map(|path| target(path)).find(|app| plain(&app.name) == key || app.id.eq_ignore_ascii_case(wanted))
}

/// The outermost app a program belongs to.
fn owner(program: &Path) -> Option<PathBuf> {
    let app = program.ancestors().filter(|path| path.extension() == Some(OsStr::new("app"))).last()?;
    // Helpers without a place of their own are not apps to use.
    (program.parent()? == app.join("Contents/MacOS")).then(|| app.to_owned())
}

fn pids() -> Vec<i32> {
    // SAFETY: a null buffer asks for the count alone.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0i32; usize::try_from(count).unwrap_or_default() + 64];
    let bytes = i32::try_from(pids.len() * size_of::<i32>()).unwrap_or_default();
    // SAFETY: the buffer holds the size given.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(usize::try_from(count).unwrap_or_default());
    pids
}

fn executable(pid: i32) -> Option<PathBuf> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer holds the size given.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    Some(OsStr::from_bytes(path.get(..length)?).into())
}

/// The process of an app, while it runs.
pub fn running(app: &Target) -> Option<i32> {
    let program = bundle(&app.path)?.executable_url()?.to_path()?;
    let real = program.canonicalize().ok();
    pids().into_iter().find(|pid| executable(*pid).is_some_and(|path| path == program || Some(&path) == real.as_ref()))
}

/// Opens the app, or a window of it, without leaving the one in front.
pub(crate) fn open(app: &Target) -> Result<(), String> {
    launch(&["-g"], app)
}

/// Brings the app to the front, for the user to see it.
pub fn show(app: &Target) -> Result<(), String> {
    launch(&[], app)
}

fn launch(options: &[&str], app: &Target) -> Result<(), String> {
    let output = Command::new("/usr/bin/open").args(options).arg("-a").arg(&app.path).output();
    let output = output.map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
}
