//! Reads a window's text through macOS Accessibility.

use crate::windows::Window;
use core_foundation::ConcreteCFType;
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFGetTypeID, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use std::ffi::c_void;
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_secs(4);
/// One unresponsive app must not hold the capture.
const REPLY_SECONDS: f32 = 1.0;
const MAX_ELEMENTS: usize = 30_000;
const MAX_CHARS: usize = 100_000;
/// Apps built on Chromium start describing their pages only once asked to.
const WARM_UP: [Duration; 3] = [Duration::from_millis(300), Duration::from_millis(500), Duration::from_millis(700)];
pub(crate) const POINT: u32 = 1;
pub(crate) const SIZE: u32 = 2;

pub(crate) type Reference = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementCreateApplication(pid: i32) -> Reference;
    fn AXUIElementSetMessagingTimeout(element: Reference, seconds: f32) -> i32;
    fn AXUIElementSetAttributeValue(element: Reference, name: CFStringRef, value: CFTypeRef) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(element: Reference, names: CFArrayRef, options: u32, values: *mut CFArrayRef) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
}

fn trusted(prompt: bool) -> bool {
    let options = CFDictionary::from_CFType_pairs(&[(
        CFString::from_static_string("AXTrustedCheckOptionPrompt"),
        CFBoolean::from(prompt),
    )]);
    // SAFETY: the dictionary lives through the call.
    unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) }
}

/// Whether macOS lets this app read other apps' text. Never prompts.
pub fn allowed() -> bool {
    trusted(false)
}

/// Shows macOS's own request.
pub fn request() -> bool {
    trusted(true)
}

pub(crate) struct Read {
    pub title: Option<String>,
    pub text: String,
}

/// The described app of a process, asked to describe its pages too.
pub(crate) fn application(pid: i32) -> Option<CFType> {
    // SAFETY: returns an element the caller owns.
    let app = unsafe { AXUIElementCreateApplication(pid) };
    if app.is_null() {
        return None;
    }
    // SAFETY: non-null and owned, see above.
    let app = unsafe { CFType::wrap_under_create_rule(app) };
    // SAFETY: `app` is a live element, and the attribute name and value outlive the call. An app
    // that does not know the attribute refuses it, which changes nothing.
    unsafe {
        AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), REPLY_SECONDS);
        AXUIElementSetAttributeValue(
            app.as_CFTypeRef(),
            CFString::from_static_string("AXManualAccessibility").as_concrete_TypeRef(),
            CFBoolean::true_value().as_CFTypeRef(),
        );
    }
    Some(app)
}

pub(crate) fn set(element: &CFType, name: &'static str, value: &CFType) -> i32 {
    // SAFETY: the element, the name and the value outlive the call.
    unsafe { AXUIElementSetAttributeValue(element.as_CFTypeRef(), CFString::from_static_string(name).as_concrete_TypeRef(), value.as_CFTypeRef()) }
}

pub(crate) fn read(target: &Window) -> Read {
    let until = Instant::now() + BUDGET;
    let Some(app) = application(target.pid) else {
        return Read { title: None, text: String::new() };
    };
    let Some(window) = matching(&app, target.frame) else {
        return Read { title: None, text: String::new() };
    };
    let title = values(&window, &["AXTitle"]).and_then(|found| words(&found[0]));
    let mut text = walk(&window, until);
    for pause in WARM_UP {
        // Its title and a few buttons are all such a window says before its page is described.
        if text.page || Instant::now() + pause >= until {
            break;
        }
        std::thread::sleep(pause);
        text = walk(&window, until);
    }
    Read { title, text: text.finish() }
}

/// The element of the captured window itself: another window's text must never come with its image.
fn matching(app: &CFType, frame: [f64; 4]) -> Option<CFType> {
    let windows = elements(values(app, &["AXWindows"])?.first()?);
    windows.into_iter().find(|window| {
        let Some(found) = values(window, &["AXPosition", "AXSize"]) else { return false };
        let (Some([x, y]), Some([w, h])) = (pair(&found[0], POINT), pair(&found[1], SIZE)) else {
            return false;
        };
        [x, y, w, h].iter().zip(frame).all(|(a, b)| (a - b).abs() <= 2.0)
    })
}

/// The attributes in order. One that is missing comes back as an error value, which every reader
/// below skips by type.
pub(crate) fn values(element: &CFType, names: &[&'static str]) -> Option<Vec<CFType>> {
    let names: Vec<CFString> = names.iter().map(|name| CFString::from_static_string(name)).collect();
    let names = CFArray::from_CFTypes(&names);
    let mut out: CFArrayRef = std::ptr::null();
    // SAFETY: `element` is a live accessibility element and `out` a valid slot for an owned array.
    let status = unsafe {
        AXUIElementCopyMultipleAttributeValues(element.as_CFTypeRef(), names.as_concrete_TypeRef(), 0, &mut out)
    };
    if out.is_null() {
        return None;
    }
    // SAFETY: non-null and owned, see above.
    let found: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(out) };
    (status == 0 && found.len() == names.len()).then(|| found.iter().map(|value| value.clone()).collect())
}

fn is(value: &CFType, kind: usize) -> bool {
    // SAFETY: `value` is a live Core Foundation object.
    unsafe { CFGetTypeID(value.as_CFTypeRef()) == kind }
}

pub(crate) fn cast<T: ConcreteCFType>(value: &CFType) -> Option<T> {
    value.downcast::<T>()
}

pub(crate) fn words(value: &CFType) -> Option<String> {
    let text = cast::<CFString>(value)?.to_string();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

pub(crate) fn items(value: &CFType) -> Vec<CFType> {
    let Some(list) = cast::<CFArray>(value) else { return Vec::new() };
    // SAFETY: accessibility arrays hold Core Foundation objects, whose type every reader checks.
    let list: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(list.as_concrete_TypeRef()) };
    list.iter().map(|item| item.clone()).collect()
}

pub(crate) fn is_element(value: &CFType) -> bool {
    // SAFETY: takes no argument.
    is(value, unsafe { AXUIElementGetTypeID() })
}

pub(crate) fn elements(value: &CFType) -> Vec<CFType> {
    let mut found = items(value);
    found.retain(is_element);
    found
}

pub(crate) fn pair(value: &CFType, kind: u32) -> Option<[f64; 2]> {
    let mut out = [0f64; 2];
    // SAFETY: the type is checked first, and CGPoint and CGSize are both two doubles. The function
    // returns false, writing nothing, when the value holds another kind.
    let read = unsafe {
        is(value, AXValueGetTypeID()) && AXValueGetValue(value.as_CFTypeRef(), kind, out.as_mut_ptr().cast())
    };
    read.then_some(out)
}

#[derive(Default)]
struct Text {
    lines: Vec<String>,
    chars: usize,
    /// The window's content was described, beyond its title and controls.
    page: bool,
    cut: bool,
}

impl Text {
    fn push(&mut self, words: &str) {
        // Labels often repeat their parent's.
        if self.lines.last().is_some_and(|last| last == words) {
            return;
        }
        let room = MAX_CHARS.saturating_sub(self.chars);
        let count = words.chars().count();
        self.cut |= count > room;
        let kept: String = words.chars().take(room).collect();
        self.chars += count.min(room);
        if !kept.is_empty() {
            self.lines.push(kept);
        }
    }

    fn finish(mut self) -> String {
        if self.cut {
            self.lines.push("[The rest of this window was not read.]".to_owned());
        }
        self.lines.join("\n")
    }
}

/// Every text in reading order, except what password fields hold.
fn walk(window: &CFType, until: Instant) -> Text {
    let mut text = Text::default();
    let mut left = vec![window.clone()];
    let mut seen = 0usize;
    while let Some(element) = left.pop() {
        seen += 1;
        if seen > MAX_ELEMENTS || text.cut || Instant::now() >= until {
            text.cut = true;
            break;
        }
        let Some(found) = values(&element, &["AXRole", "AXSubrole", "AXValue", "AXTitle", "AXDescription", "AXChildren"]) else {
            continue;
        };
        let role = words(&found[0]).unwrap_or_default();
        if words(&found[1]).as_deref() == Some("AXSecureTextField") {
            continue;
        }
        let children = elements(&found[5]);
        match role.as_str() {
            "AXMenuBar" | "AXMenu" | "AXScrollBar" => continue,
            "AXStaticText" | "AXTextArea" | "AXTextField" | "AXComboBox" => {
                text.page |= role != "AXTextField" && role != "AXComboBox";
                if let Some(words) = words(&found[2]).or_else(|| words(&found[4])) {
                    text.push(&words);
                    // The children repeat the same words, run by run.
                    continue;
                }
            }
            "AXWindow" => {}
            _ if children.is_empty() => {
                if let Some(words) = words(&found[3]).or_else(|| words(&found[4])) {
                    text.push(&words);
                }
            }
            _ => {}
        }
        left.extend(children.into_iter().rev());
    }
    text
}
