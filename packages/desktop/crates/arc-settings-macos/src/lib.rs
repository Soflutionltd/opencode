//! Own the WebKit bridge at the boundary of Rune's window-local native view.
#![cfg(target_os = "macos")]

#[cfg(arc_settings)]
pub fn panel(
    folder: &str,
    language: &str,
    page: &str,
    connection: Option<(&str, &str)>,
) -> Option<rune::NativeView> {
    use rune::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::{CString, c_char, c_void};

    unsafe extern "C" {
        fn arc_settings_attach(
            host: *mut c_void,
            folder: *const c_char,
            language: *const c_char,
            page: *const c_char,
            server: *const c_char,
            authorization: *const c_char,
        ) -> bool;
    }
    let view = rune::NativeView::new();
    let RawWindowHandle::AppKit(handle) = view.window_handle().ok()?.as_raw() else {
        return None;
    };
    let folder = CString::new(folder).ok()?;
    let language = CString::new(language).ok()?;
    let page = CString::new(page).ok()?;
    let (base, auth) = connection.unwrap_or_default();
    let server = CString::new(base).ok()?;
    let authorization = CString::new(auth).ok()?;
    // SAFETY: Rune retains the NSView on the main thread through this call. Swift copies
    // all C strings synchronously and mounts the web view as a child of that NSView.
    let attached = unsafe {
        arc_settings_attach(
            handle.ns_view.as_ptr(),
            folder.as_ptr(),
            language.as_ptr(),
            page.as_ptr(),
            server.as_ptr(),
            authorization.as_ptr(),
        )
    };
    attached.then_some(view)
}

#[cfg(not(arc_settings))]
pub fn panel(_: &str, _: &str, _: &str, _: Option<(&str, &str)>) -> Option<rune::NativeView> {
    None
}
