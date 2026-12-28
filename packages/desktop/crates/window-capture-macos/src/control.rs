//! Uses an app the way assistive technologies do: reads what its window shows, then presses, types
//! and scrolls inside that app alone. The user's pointer never moves and no app comes forward.

use crate::apps::{self, Target};
use crate::keys;
use crate::text::{self, Reference, cast, elements, pair, values, words};
use crate::windows::{self, Window};
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const READ: Duration = Duration::from_secs(5);
const LAUNCH: Duration = Duration::from_secs(12);
/// What a press starts is usually drawn by then.
const SETTLE: Duration = Duration::from_millis(400);
const MAX_LINES: usize = 1_200;
const MAX_CHARS: usize = 60_000;
const MAX_WORDS: usize = 400;
const MAX_VALUE: usize = 4_000;
const MAX_ELEMENTS: usize = 12_000;
/// Asking an element what it can do is one more message to its app.
const MAX_ASKED: usize = 1_500;
const MOVES: usize = 6;
const WARM_UP: Duration = Duration::from_millis(700);
/// An image is as wide as its window in points, so its coordinates are those of a click.
const QUALITY: &str = "70";

type Status = i32;
const DONE: Status = 0;

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCopyActionNames(element: Reference, names: *mut Reference) -> Status;
    fn AXUIElementPerformAction(element: Reference, action: CFStringRef) -> Status;
    fn AXUIElementIsAttributeSettable(element: Reference, name: CFStringRef, settable: *mut u8) -> Status;
    fn AXUIElementCopyElementAtPosition(app: Reference, x: f32, y: f32, element: *mut Reference) -> Status;
    fn AXUIElementGetPid(element: Reference, pid: *mut i32) -> Status;
    fn CGEventCreateMouseEvent(source: Reference, kind: u32, at: Point, button: u32) -> Reference;
    fn CGEventCreateScrollWheelEvent2(source: Reference, unit: u32, wheels: u32, first: i32, second: i32, third: i32) -> Reference;
    fn CGEventSetLocation(event: Reference, at: Point);
    fn CGEventSetIntegerValueField(event: Reference, field: u32, value: i64);
    fn CGEventPostToPid(pid: i32, event: Reference);
}

pub enum Place {
    /// The number an element had in the last reading.
    Element(usize),
    /// Points from the top left of the window, as in its image.
    At(f64, f64),
}

pub enum Action {
    Click { place: Place, double: bool, right: bool },
    /// Fills a field, or types where the insertion point is.
    Type { field: Option<usize>, text: String },
    Keys(String),
    /// In pages, down or up when negative.
    Scroll { place: Option<Place>, pages: f64 },
    Menu(Vec<String>),
    Wait(Duration),
}

pub struct Seen {
    pub text: String,
    /// A JPEG of the window alone.
    pub image: Option<Vec<u8>>,
}

pub enum Failure {
    /// The Accessibility permission is missing.
    NotAllowed,
    Stopped,
    Other(String),
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

impl From<&str> for Failure {
    fn from(reason: &str) -> Self {
        Self::Other(reason.to_owned())
    }
}

struct Sight {
    pid: i32,
    app: CFType,
    window: Window,
    refs: Vec<CFType>,
}

/// Keeps what it last read of each app. It lives on one thread.
#[derive(Default)]
pub struct Operator {
    seen: HashMap<String, Sight>,
}

fn name(words: &'static str) -> CFString {
    CFString::from_static_string(words)
}

fn attribute(element: &CFType, key: &'static str) -> Option<CFType> {
    values(element, &[key])?.pop()
}

fn element(element: &CFType, key: &'static str) -> Option<CFType> {
    attribute(element, key).filter(text::is_element)
}

fn role(element: &CFType) -> String {
    attribute(element, "AXRole").and_then(|role| words(&role)).unwrap_or_default()
}

fn secure(element: &CFType) -> bool {
    attribute(element, "AXSubrole").and_then(|kind| words(&kind)).as_deref() == Some("AXSecureTextField")
}

fn frame(element: &CFType) -> Option<[f64; 4]> {
    let found = values(element, &["AXPosition", "AXSize"])?;
    let ([x, y], [w, h]) = (pair(&found[0], text::POINT)?, pair(&found[1], text::SIZE)?);
    Some([x, y, w, h])
}

fn actions(element: &CFType) -> Vec<String> {
    let mut names: Reference = std::ptr::null();
    // SAFETY: `element` is live and `names` a valid slot for an owned array.
    let status = unsafe { AXUIElementCopyActionNames(element.as_CFTypeRef(), &mut names) };
    if status != DONE || names.is_null() {
        return Vec::new();
    }
    // SAFETY: non-null and owned, see above.
    let names = unsafe { CFType::wrap_under_create_rule(names) };
    text::items(&names).iter().filter_map(words).collect()
}

fn perform(element: &CFType, action: &'static str) -> bool {
    // SAFETY: `element` is live and the name outlives the call.
    unsafe { AXUIElementPerformAction(element.as_CFTypeRef(), name(action).as_concrete_TypeRef()) == DONE }
}

fn settable(element: &CFType, key: &'static str) -> bool {
    let mut yes = 0u8;
    // SAFETY: `element` is live and `yes` a valid slot for a Boolean, one byte.
    let status = unsafe { AXUIElementIsAttributeSettable(element.as_CFTypeRef(), name(key).as_concrete_TypeRef(), &mut yes) };
    status == DONE && yes != 0
}

fn set(element: &CFType, key: &'static str, value: &CFType) -> bool {
    settable(element, key) && text::set(element, key, value) == DONE
}

fn owned_by(element: &CFType, pid: i32) -> bool {
    let mut found = 0;
    // SAFETY: `element` is live and `found` a valid slot.
    unsafe { AXUIElementGetPid(element.as_CFTypeRef(), &mut found) == DONE && found == pid }
}

fn near(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 2.0)
}

impl Sight {
    /// The described element of the window shown.
    fn root(&self) -> Option<CFType> {
        let mut windows = attribute(&self.app, "AXWindows").map(|list| elements(&list)).unwrap_or_default();
        // A sheet has a window of its own but is no window for Accessibility.
        windows.extend(element(&self.app, "AXFocusedWindow"));
        let sheets: Vec<CFType> = windows.iter().filter_map(|own| attribute(own, "AXChildren")).flat_map(|list| elements(&list)).filter(|own| role(own) == "AXSheet").collect();
        windows.extend(sheets);
        windows.into_iter().find(|own| frame(own).is_some_and(|found| near(found, self.window.frame)))
    }

    fn element(&self, number: usize) -> Result<&CFType, Failure> {
        let found = number.checked_sub(1).and_then(|index| self.refs.get(index));
        let found = found.ok_or_else(|| format!("No element [{number}] in the last reading."))?;
        if role(found).is_empty() || !owned_by(found, self.pid) {
            return Err(format!("Element [{number}] is gone. Look again.").into());
        }
        Ok(found)
    }

    /// Where a place is on screen.
    fn point(&self, place: &Place) -> Result<Point, Failure> {
        let [left, top, width, height] = self.window.frame;
        match *place {
            Place::Element(number) => {
                let [x, y, w, h] = frame(self.element(number)?).ok_or("This element has no place on screen.")?;
                Ok(Point { x: x + w / 2.0, y: y + h / 2.0 })
            }
            Place::At(x, y) if (0.0..width).contains(&x) && (0.0..height).contains(&y) => Ok(Point { x: left + x, y: top + y }),
            Place::At(..) => Err(format!("This point is outside the window, which is {width} by {height}.").into()),
        }
    }

    fn at(&self, point: Point) -> Option<CFType> {
        let mut found: Reference = std::ptr::null();
        // SAFETY: `app` is live and `found` a valid slot for an owned element.
        let status = unsafe { AXUIElementCopyElementAtPosition(self.app.as_CFTypeRef(), point.x as f32, point.y as f32, &mut found) };
        if status != DONE || found.is_null() {
            return None;
        }
        // SAFETY: non-null and owned, see above.
        Some(unsafe { CFType::wrap_under_create_rule(found) }).filter(|found| owned_by(found, self.pid))
    }

    fn mouse(&self, kind: u32, button: u32, point: Point, count: i64) {
        // SAFETY: no source is needed; the result is null or an owned event.
        let event = unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, point, button) };
        if event.is_null() {
            return;
        }
        // SAFETY: non-null and owned, see above.
        let event = unsafe { CFType::wrap_under_create_rule(event) };
        let window = i64::from(self.window.id);
        // Click count, then the window under the pointer, which is elsewhere.
        for (field, value) in [(1, count), (91, window), (92, window)] {
            // SAFETY: the event is live and these fields hold integers.
            unsafe { CGEventSetIntegerValueField(event.as_CFTypeRef(), field, value) };
        }
        // SAFETY: the event is live. It goes to this process only.
        unsafe { CGEventPostToPid(self.pid, event.as_CFTypeRef()) };
        sleep(Duration::from_millis(25));
    }

    fn press(&self, point: Point, double: bool, right: bool) {
        let (down, up, button) = if right { (3, 4, 1) } else { (1, 2, 0) };
        for count in 1..=if double { 2 } else { 1 } {
            self.mouse(down, button, point, count);
            self.mouse(up, button, point, count);
        }
    }

    fn click(&self, place: &Place, double: bool, right: bool) -> Result<(), Failure> {
        let point = self.point(place);
        let mut own = match place {
            Place::Element(number) => {
                let own = self.element(*number)?.clone();
                perform(&own, "AXScrollToVisible");
                Some(own)
            }
            Place::At(..) => {
                let Ok(point) = point else { return point.map(|_| ()) };
                self.at(point)
            }
        };
        // The words of a button are often an element of their own.
        for _ in 0..4 {
            let Some(target) = own else { break };
            let can = actions(&target);
            let wanted = match (right, double) {
                (true, _) => "AXShowMenu",
                (false, true) => "AXOpen",
                (false, false) => "AXPress",
            };
            if can.iter().any(|action| action == wanted) && perform(&target, wanted) {
                return Ok(());
            }
            if !right && !double {
                let kind = role(&target);
                if matches!(kind.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox") && set(&target, "AXFocused", &CFBoolean::true_value().as_CFType()) {
                    return Ok(());
                }
                if matches!(kind.as_str(), "AXRow" | "AXCell") && set(&target, "AXSelected", &CFBoolean::true_value().as_CFType()) {
                    return Ok(());
                }
            }
            if matches!(role(&target).as_str(), "AXWindow" | "AXSheet" | "AXWebArea" | "AXScrollArea") {
                break;
            }
            own = element(&target, "AXParent");
        }
        // Scrolling into view may have moved it.
        self.press(self.point(place)?, double, right);
        Ok(())
    }

    fn write(&self, field: Option<usize>, words: &str, stop: &AtomicBool) -> Result<(), Failure> {
        let own = match field {
            Some(number) => Some(self.element(number)?.clone()),
            None => element(&self.app, "AXFocusedUIElement"),
        };
        if own.as_ref().is_some_and(secure) {
            return Err("Passwords are for the user to type.".into());
        }
        if let (Some(_), Some(own)) = (field, &own) {
            let text = CFString::new(words).as_CFType();
            if set(own, "AXValue", &text) {
                let now = attribute(own, "AXValue").and_then(|value| cast::<CFString>(&value)).map(|value| value.to_string());
                if now.as_deref() == Some(words) {
                    // The field ends its edit as if typed in.
                    perform(own, "AXConfirm");
                    return Ok(());
                }
            }
            if !set(own, "AXFocused", &CFBoolean::true_value().as_CFType()) {
                self.press(self.point(&Place::Element(field.unwrap_or_default()))?, false, false);
            }
            sleep(Duration::from_millis(80));
            let focused = element(&self.app, "AXFocusedUIElement");
            if focused.as_ref().is_some_and(secure) {
                return Err("Passwords are for the user to type.".into());
            }
            keys::press(self.pid, &keys::parse("cmd+a")?);
        }
        // Some apps read keys one by one. Long texts only go to apps that take several at once.
        let letters: Vec<char> = words.chars().collect();
        for chunk in letters.chunks(if letters.len() > 200 { 16 } else { 1 }) {
            if stop.load(Ordering::Acquire) {
                return Err(Failure::Stopped);
            }
            keys::write(self.pid, &chunk.iter().collect::<String>());
            sleep(Duration::from_millis(12));
        }
        Ok(())
    }

    fn keys(&self, chord: &str) -> Result<(), Failure> {
        let chord = keys::parse(chord)?;
        // The menus know their shortcuts on every keyboard, and work behind other apps.
        if chord.command
            && let Some(letter) = chord.letter
            && let Some(item) = self.shortcut(letter, chord.marks())
        {
            return if perform(&item, "AXPress") { Ok(()) } else { Err("This menu item is not available now, or not while the app stays behind others. Try the buttons of its window.".into()) };
        }
        keys::press(self.pid, &chord);
        Ok(())
    }

    /// The menus of the app. The first is the one of the system, which can shut the computer down.
    fn menus(&self) -> Vec<CFType> {
        let bar = element(&self.app, "AXMenuBar").and_then(|bar| attribute(&bar, "AXChildren"));
        bar.map(|list| elements(&list)).unwrap_or_default().into_iter().skip(1).collect()
    }

    fn shortcut(&self, letter: char, marks: i64) -> Option<CFType> {
        let until = Instant::now() + Duration::from_secs(2);
        let mut left = self.menus();
        while let Some(item) = left.pop().filter(|_| Instant::now() < until) {
            let Some(found) = values(&item, &["AXMenuItemCmdChar", "AXMenuItemCmdModifiers", "AXChildren"]) else { continue };
            let same = words(&found[0]).is_some_and(|own| own.to_lowercase().chars().eq([letter]));
            if same && cast::<CFNumber>(&found[1]).and_then(|own| own.to_i64()) == Some(marks) {
                return Some(item);
            }
            left.extend(elements(&found[2]));
        }
        None
    }

    fn menu(&self, path: &[String]) -> Result<(), Failure> {
        let mut level = self.menus();
        let mut chosen: Option<CFType> = None;
        for wanted in path {
            let plain = |text: &str| text.trim().trim_end_matches(['…', '.']).to_lowercase();
            let titles: Vec<(String, CFType)> = level
                .into_iter()
                .flat_map(|item| if role(&item) == "AXMenu" { attribute(&item, "AXChildren").map(|list| elements(&list)).unwrap_or_default() } else { vec![item] })
                .filter_map(|item| Some((words(&attribute(&item, "AXTitle")?)?, item)))
                .collect();
            let Some((_, item)) = titles.iter().find(|(title, _)| plain(title) == plain(wanted)) else {
                let titles: Vec<&str> = titles.iter().map(|(title, _)| title.as_str()).collect();
                return Err(format!("No menu {wanted:?}. It has: {}.", titles.join(", ")).into());
            };
            let item = item.clone();
            level = attribute(&item, "AXChildren").map(|list| elements(&list)).unwrap_or_default();
            chosen = Some(item);
        }
        let item = chosen.ok_or("Name the menu, then its item.")?;
        if attribute(&item, "AXEnabled").and_then(|on| cast::<CFBoolean>(&on)).is_some_and(|on| !bool::from(on)) {
            return Err("This menu item is not available now, or not while the app stays behind others. Try the buttons of its window.".into());
        }
        if perform(&item, "AXPress") { Ok(()) } else { Err("The app refused this menu item.".into()) }
    }

    fn scroll(&self, place: Option<&Place>, pages: f64) -> Result<(), Failure> {
        let [left, top, width, height] = self.window.frame;
        let point = place.map_or(Ok(Point { x: left + width / 2.0, y: top + height / 2.0 }), |place| self.point(place))?;
        let mut own = match place {
            Some(Place::Element(number)) => Some(self.element(*number)?.clone()),
            _ => self.at(point),
        };
        let mut tall = height;
        while let Some(area) = own {
            if role(&area) != "AXScrollArea" {
                own = element(&area, "AXParent");
                continue;
            }
            tall = frame(&area).map_or(height, |own| own[3]);
            let Some(bar) = element(&area, "AXVerticalScrollBar") else { break };
            let whole = attribute(&area, "AXContents").map(|list| elements(&list)).unwrap_or_default();
            let whole = whole.iter().filter_map(frame).map(|own| own[3]).fold(0.0, f64::max);
            let now = attribute(&bar, "AXValue").and_then(|value| cast::<CFNumber>(&value)).and_then(|value| value.to_f64());
            if let (Some(now), true) = (now, whole > tall) {
                let next = (now + pages * tall * 0.9 / (whole - tall)).clamp(0.0, 1.0);
                if set(&bar, "AXValue", &CFNumber::from(next).as_CFType()) {
                    return Ok(());
                }
            }
            break;
        }
        // Wheels count up as positive. The unit is a pixel.
        let mut rest = -(pages * tall * 0.9).round() as i32;
        while rest != 0 {
            let step = rest.clamp(-120, 120);
            rest -= step;
            // SAFETY: no source is needed; the result is null or an owned event.
            let event = unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 1, step, 0, 0) };
            if event.is_null() {
                break;
            }
            // SAFETY: non-null and owned, see above.
            let event = unsafe { CFType::wrap_under_create_rule(event) };
            // SAFETY: the event is live. It goes to this process only.
            unsafe {
                CGEventSetLocation(event.as_CFTypeRef(), point);
                CGEventPostToPid(self.pid, event.as_CFTypeRef());
            }
            sleep(Duration::from_millis(12));
        }
        Ok(())
    }

    fn act(&self, action: &Action, stop: &AtomicBool) -> Result<(), Failure> {
        match action {
            Action::Click { place, double, right } => self.click(place, *double, *right),
            Action::Type { field, text } => self.write(*field, text, stop),
            Action::Keys(chord) => self.keys(chord),
            Action::Scroll { place, pages } => self.scroll(place.as_ref(), *pages),
            Action::Menu(path) => self.menu(path),
            Action::Wait(time) => pause(*time, stop),
        }
    }
}

fn pause(time: Duration, stop: &AtomicBool) -> Result<(), Failure> {
    let until = Instant::now() + time;
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(Failure::Stopped);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        sleep(left.min(Duration::from_millis(100)));
    }
}

/// The process and the windows of an app, opened behind the others when it has none.
fn ready(app: &Target, stop: &AtomicBool) -> Result<(i32, Vec<Window>), Failure> {
    let found = |pid: Option<i32>| pid.map(|pid| (pid, windows::of(pid))).filter(|(_, windows)| !windows.is_empty());
    if let Some(found) = found(apps::running(app)) {
        return Ok(found);
    }
    apps::open(app)?;
    let until = Instant::now() + LAUNCH;
    while Instant::now() < until {
        pause(Duration::from_millis(250), stop)?;
        if let Some(found) = found(apps::running(app)) {
            // Its first window is still being filled.
            pause(SETTLE, stop)?;
            return Ok(found);
        }
    }
    Err(format!("{} shows no window.", app.name).into())
}

impl Operator {
    /// Reads the window of an app, opening the app first when needed.
    pub fn look(&mut self, app: &Target, wanted: Option<u32>, image: bool, stop: &AtomicBool) -> Result<Seen, Failure> {
        if apps::forbidden(&app.id) {
            return Err("This app is never available to agents.".into());
        }
        if !text::allowed() {
            return Err(Failure::NotAllowed);
        }
        let (pid, mut windows) = ready(app, stop)?;
        let described = text::application(pid).ok_or("The app cannot be read.")?;
        let index = match wanted {
            Some(id) => windows.iter().position(|own| own.id == id).ok_or("This window is closed.")?,
            None => {
                let focused = element(&described, "AXFocusedWindow").and_then(|own| frame(&own));
                focused.and_then(|focused| windows.iter().position(|own| near(own.frame, focused))).unwrap_or(0)
            }
        };
        let window = windows.swap_remove(index);
        let mut sight = Sight { pid, app: described, window, refs: Vec::new() };
        let mut root = sight.root();
        for _ in 0..MOVES {
            if root.is_some() {
                break;
            }
            // It is still opening, or moving.
            pause(SETTLE, stop)?;
            if let Some(now) = windows::of(pid).into_iter().find(|own| own.id == sight.window.id) {
                sight.window = now;
            }
            root = sight.root();
        }
        let (mut lines, mut content) = root.as_ref().map(|root| sight.outline(root)).unwrap_or_default();
        if !content {
            // Apps built on Chromium start describing their pages only once asked to.
            pause(WARM_UP, stop)?;
            if let Some(root) = &root {
                (lines, content) = sight.outline(root);
            }
        }
        let [_, _, width, height] = sight.window.frame;
        let title = sight.window.title.as_deref().unwrap_or_default();
        let mut text = format!("{}, window {} {title:?}, {width} by {height} points", app.name, sight.window.id);
        // The others are helpers the user never sees.
        let known: Vec<[f64; 4]> = attribute(&sight.app, "AXWindows").map(|list| elements(&list)).unwrap_or_default().iter().filter_map(frame).collect();
        windows.retain(|own| known.iter().any(|frame| near(*frame, own.frame)));
        for other in windows {
            text.push_str(&format!("\nOther window {}: {:?}", other.id, other.title.unwrap_or_default()));
        }
        text.push_str("\n\n");
        if !content {
            text.push_str("The app describes little of this window. Use its image and x, y.\n");
        }
        text.push_str(&lines.join("\n"));
        let image = if image && crate::screen_allowed() { picture(&sight.window) } else { None };
        self.seen.insert(app.id.clone(), sight);
        Ok(Seen { text, image })
    }

    /// Does the actions in order. The first that fails ends it, and says how many were done.
    pub fn act(&self, app: &Target, actions: &[Action], stop: &AtomicBool, mut told: impl FnMut(usize)) -> Result<(), (usize, Failure)> {
        if !text::allowed() {
            return Err((0, Failure::NotAllowed));
        }
        let sight = self.seen.get(&app.id).filter(|sight| apps::running(app) == Some(sight.pid));
        let sight = sight.ok_or((0, Failure::from("Look at this app before using it.")))?;
        for (done, action) in actions.iter().enumerate() {
            if stop.load(Ordering::Acquire) {
                return Err((done, Failure::Stopped));
            }
            told(done);
            sight.act(action, stop).map_err(|failure| (done, failure))?;
            pause(if done + 1 == actions.len() { SETTLE } else { Duration::from_millis(120) }, stop).map_err(|failure| (done + 1, failure))?;
        }
        Ok(())
    }

    /// What an element is called, for the user to follow.
    pub fn called(&self, app: &str, number: usize) -> Option<String> {
        let own = self.seen.get(app)?.refs.get(number.checked_sub(1)?)?;
        label(own)
    }
}

fn label(own: &CFType) -> Option<String> {
    values(own, &["AXTitle", "AXDescription", "AXPlaceholderValue"])?.iter().find_map(words).map(|words| short(&words, 60))
}

fn short(words: &str, most: usize) -> String {
    let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= most {
        return line;
    }
    line.chars().take(most).chain(['…']).collect()
}

/// What to call a role. `None` is a container, shown only through what it holds.
fn kind(role: &str) -> Option<&'static str> {
    Some(match role {
        "AXButton" => "button",
        "AXCheckBox" => "checkbox",
        "AXRadioButton" => "radio button",
        "AXPopUpButton" | "AXMenuButton" => "menu button",
        "AXTextField" => "text field",
        "AXTextArea" => "text area",
        "AXComboBox" => "combo box",
        "AXLink" => "link",
        "AXSlider" => "slider",
        "AXIncrementor" => "stepper",
        "AXDisclosureTriangle" => "disclosure",
        "AXMenuItem" => "menu item",
        "AXTab" => "tab",
        "AXRow" => "row",
        "AXCell" => "cell",
        "AXImage" => "image",
        "AXHeading" => "heading",
        "AXSheet" => "sheet",
        "AXStaticText" => "text",
        _ => return None,
    })
}

impl Sight {
    /// One line for each thing the window shows, and whether it shows more than its frame.
    fn outline(&mut self, root: &CFType) -> (Vec<String>, bool) {
        let until = Instant::now() + READ;
        let [left, top, width, height] = self.window.frame;
        let (mut lines, mut refs) = (Vec::<String>::new(), Vec::new());
        let (mut chars, mut seen, mut asked, mut away, mut content, mut cut) = (0, 0, 0, 0, false, false);
        let mut open = vec![(root.clone(), 0usize, false)];
        while let Some((own, depth, named)) = open.pop() {
            seen += 1;
            if seen > MAX_ELEMENTS || lines.len() >= MAX_LINES || chars >= MAX_CHARS || Instant::now() >= until {
                cut = true;
                break;
            }
            let Some(found) = values(
                &own,
                &["AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXChildren", "AXPosition", "AXSize", "AXEnabled", "AXFocused", "AXSelected", "AXPlaceholderValue", "AXHelp"],
            ) else {
                continue;
            };
            let role = words(&found[0]).unwrap_or_default();
            if matches!(role.as_str(), "AXMenuBar" | "AXScrollBar" | "AXSplitter" | "AXGrowArea") {
                continue;
            }
            if let (Some([x, y]), Some([w, h])) = (pair(&found[6], text::POINT), pair(&found[7], text::SIZE))
                && w > 0.0
                && h > 0.0
                && (x + w <= left || x >= left + width || y + h <= top || y >= top + height)
            {
                away += 1;
                continue;
            }
            let special = words(&found[1]).unwrap_or_default();
            let hidden = special == "AXSecureTextField";
            let yes = |value: &CFType| cast::<CFBoolean>(value).map(bool::from);
            let written = matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox");
            let title = words(&found[2]).or_else(|| words(&found[3])).or_else(|| {
                let drawn = match special.as_str() {
                    "AXCloseButton" => "Close window",
                    "AXMinimizeButton" => "Minimize window",
                    "AXZoomButton" | "AXFullScreenButton" => "Zoom window",
                    _ => return (role == "AXButton").then(|| words(&found[12])).flatten(),
                };
                Some(drawn.to_owned())
            });
            let value = if hidden { None } else { words(&found[4]).or_else(|| cast::<CFNumber>(&found[4]).and_then(|value| value.to_f64()).map(|value| value.to_string())) };
            let children = elements(&found[5]);
            content |= matches!(role.as_str(), "AXWebArea" | "AXTextArea" | "AXRow" | "AXStaticText") || (kind(&role).is_some() && depth > 2);
            let plain = role == "AXStaticText";
            let title = if plain { value.clone().or(title) } else { title };
            let mut usable = matches!(
                role.as_str(),
                "AXButton" | "AXCheckBox" | "AXRadioButton" | "AXPopUpButton" | "AXMenuButton" | "AXLink" | "AXSlider" | "AXIncrementor" | "AXDisclosureTriangle" | "AXMenuItem" | "AXTab" | "AXRow"
            ) || written;
            if !usable && !named && asked < MAX_ASKED && !matches!(role.as_str(), "AXWindow" | "AXSheet" | "AXWebArea" | "AXScrollArea") {
                asked += 1;
                usable = actions(&own).iter().any(|action| action == "AXPress" || action == "AXOpen");
            }
            let shown = kind(&role).filter(|_| title.is_some() || value.is_some() || usable);
            let shown = shown.or_else(|| (usable || (title.is_some() && children.is_empty())).then_some("item"));
            // The words of a named control repeat it.
            let repeated = named && plain;
            let mut below = depth;
            if let Some(what) = shown.filter(|_| !repeated) {
                let mut line = "  ".repeat(depth.min(12));
                if usable {
                    refs.push(own.clone());
                    line.push_str(&format!("[{}] ", refs.len()));
                }
                line.push_str(what);
                if let Some(title) = &title {
                    line.push_str(&format!(" {:?}", short(title, MAX_WORDS)));
                }
                if hidden {
                    line.push_str(" (password, hidden)");
                } else if !plain && let Some(value) = value.filter(|value| Some(value) != title.as_ref()) {
                    let kept: String = value.chars().take(MAX_VALUE).collect();
                    line.push_str(&format!(" = {kept:?}{}", if kept.len() < value.len() { "…" } else { "" }));
                }
                if written && title.is_none() && let Some(hint) = words(&found[11]) {
                    line.push_str(&format!(" hint {:?}", short(&hint, 80)));
                }
                for (state, on) in [(" disabled", yes(&found[8]) == Some(false) && usable), (" focused", yes(&found[9]) == Some(true)), (" selected", yes(&found[10]) == Some(true))] {
                    if on {
                        line.push_str(state);
                    }
                }
                chars += line.chars().count();
                lines.push(line);
                below += 1;
            }
            // What is written in a field, or in a text, repeats it run by run.
            if written || plain {
                continue;
            }
            let named = named || (usable && title.is_some() && role != "AXRow");
            open.extend(children.into_iter().rev().map(|child| (child, below, named)));
        }
        if away > 0 {
            lines.push(format!("({away} more elements are out of view: scroll to reach them)"));
        }
        if cut {
            lines.push("(The rest of this window was not read.)".to_owned());
        }
        self.refs = refs;
        (lines, content)
    }
}

/// The window alone, at one pixel for each point.
fn picture(window: &Window) -> Option<Vec<u8>> {
    let png = crate::image(window.id).ok()?;
    crate::smaller(&png, window.frame[2].round() as u32, QUALITY)
}

