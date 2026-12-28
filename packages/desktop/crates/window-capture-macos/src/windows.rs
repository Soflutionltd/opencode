//! Finds the frontmost window of another app.

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;

const ON_SCREEN_ONLY: u32 = 1;
const EXCLUDE_DESKTOP: u32 = 1 << 4;
/// Smaller ones are menus, tooltips and helper windows.
const MIN_SIDE: f64 = 80.0;

pub(crate) struct Window {
    pub id: u32,
    pub pid: i32,
    pub app: String,
    pub title: Option<String>,
    /// x, y, width and height in screen points.
    pub frame: [f64; 4],
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
}

type Info = CFDictionary<CFString, CFType>;

fn number(info: &Info, key: &'static str) -> Option<f64> {
    info.find(CFString::from_static_string(key))?.downcast::<CFNumber>()?.to_f64()
}

fn string(info: &Info, key: &'static str) -> Option<String> {
    let value = info.find(CFString::from_static_string(key))?.downcast::<CFString>()?.to_string();
    (!value.trim().is_empty()).then_some(value)
}

fn frame(info: &Info) -> Option<[f64; 4]> {
    let bounds = info.find(CFString::from_static_string("kCGWindowBounds"))?.downcast::<CFDictionary>()?;
    // SAFETY: CoreGraphics documents these bounds as a dictionary of strings to numbers.
    let bounds = unsafe { Info::wrap_under_get_rule(bounds.as_concrete_TypeRef()) };
    Some([number(&bounds, "X")?, number(&bounds, "Y")?, number(&bounds, "Width")?, number(&bounds, "Height")?])
}

fn windows(options: u32) -> Vec<Info> {
    // SAFETY: the function returns null or an array the caller owns.
    let list = unsafe { CGWindowListCopyWindowInfo(options, 0) };
    if list.is_null() {
        return Vec::new();
    }
    // SAFETY: a non-null result is an owned array of dictionaries keyed by strings.
    let list: CFArray<Info> = unsafe { CFArray::wrap_under_create_rule(list) };
    list.iter().map(|info| info.clone()).collect()
}

fn window(info: &Info) -> Option<Window> {
    let frame = frame(info)?;
    let regular = number(info, "kCGWindowLayer")? == 0.0
        && number(info, "kCGWindowAlpha").is_none_or(|alpha| alpha > 0.0)
        && frame[2] >= MIN_SIDE
        && frame[3] >= MIN_SIDE;
    regular.then_some(())?;
    Some(Window {
        id: number(info, "kCGWindowNumber")? as u32,
        pid: number(info, "kCGWindowOwnerPID")? as i32,
        app: string(info, "kCGWindowOwnerName")?,
        title: string(info, "kCGWindowName"),
        frame,
    })
}

pub(crate) fn front(own: u32) -> Option<Window> {
    // Front to back.
    windows(ON_SCREEN_ONLY | EXCLUDE_DESKTOP).iter().filter_map(window).find(|window| f64::from(window.pid) != f64::from(own))
}

/// The windows of one process, the ones on screen first.
pub(crate) fn of(pid: i32) -> Vec<Window> {
    let mut found: Vec<Window> = windows(ON_SCREEN_ONLY | EXCLUDE_DESKTOP).iter().filter_map(window).filter(|window| window.pid == pid).collect();
    let hidden = windows(EXCLUDE_DESKTOP);
    let hidden = hidden.iter().filter_map(window).filter(|window| window.pid == pid);
    let hidden: Vec<Window> = hidden.filter(|window| !found.iter().any(|own| own.id == window.id)).collect();
    found.extend(hidden);
    found
}
