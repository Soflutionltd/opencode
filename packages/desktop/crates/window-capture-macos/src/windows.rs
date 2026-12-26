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

pub(crate) fn front(own: u32) -> Option<Window> {
    // SAFETY: the function returns null or an array the caller owns.
    let list = unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, 0) };
    if list.is_null() {
        return None;
    }
    // SAFETY: a non-null result is an owned array of dictionaries keyed by strings.
    let list: CFArray<Info> = unsafe { CFArray::wrap_under_create_rule(list) };
    // Front to back.
    list.iter().find_map(|info| {
        let pid = number(&info, "kCGWindowOwnerPID")?;
        let frame = frame(&info)?;
        let regular = number(&info, "kCGWindowLayer")? == 0.0
            && number(&info, "kCGWindowAlpha").is_none_or(|alpha| alpha > 0.0)
            && frame[2] >= MIN_SIDE
            && frame[3] >= MIN_SIDE;
        (regular && pid != f64::from(own)).then(|| {
            Some(Window {
                id: number(&info, "kCGWindowNumber")? as u32,
                pid: pid as i32,
                app: string(&info, "kCGWindowOwnerName")?,
                title: string(&info, "kCGWindowName"),
                frame,
            })
        })?
    })
}
