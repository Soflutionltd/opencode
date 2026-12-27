use std::sync::{Mutex, MutexGuard, PoisonError};

pub mod bundle;
pub mod busy;
pub mod dl;
pub mod error;
#[cfg(feature = "ring")]
pub mod hash;
pub mod job;
pub mod memory;
pub mod mime;
pub mod page;
pub mod path;
pub mod rng;
pub mod temp;
pub mod text_boundary;
pub mod time;
#[cfg(windows)]
pub mod win;

/// Whether this is the client ArcCode carries. It is named `arccode`, sits beside `arccode-server` in the app, and
/// shares the conversations of the app through the one service that owns them, so it never starts a private server
/// and never finds another program's.
pub const ARCCODE: bool = cfg!(feature = "arccode");

/// The product's name, as people read it.
pub const PRODUCT: &str = if ARCCODE { "ArcCode" } else { "OpenCode" };
/// How it is typed in a terminal.
pub const COMMAND: &str = if ARCCODE { "arccode" } else { "opencode" };

/// Whether only the user may answer a permission request, from what its metadata has set to true. ArcCode marks what it asks by default,
/// without a rule of the user, with `arcDefault`: `--auto` covers it.
pub fn must_ask(marked: impl Fn(&str) -> bool) -> bool {
    marked("required") && !(ARCCODE && marked("arcDefault"))
}

/// `text` with the product's name, for texts shared with OpenCode. The files keep theirs.
pub fn product(text: &str) -> std::borrow::Cow<'_, str> {
    if !ARCCODE {
        return text.into();
    }
    let own = text.replace("OpenCode", "ArcCode").replace("opencode", "arccode");
    own.replace("arccode.json", "opencode.json").replace(".arccode", ".opencode").into()
}

/// Locks `mutex`, and takes the guard of a poisoned one: a panic on another thread leaves the data usable.
pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A `serde_json::Value` object, like a TS object literal: `json_object!{ "type": "status", "error"?: error }`.
/// A key marked `?` takes an `Option` and is left out when it is `None`, as `JSON.stringify` drops `undefined`.
/// `..value` spreads the members of an object value, as `...value` does; other values add nothing.
/// `"key": move value` (or `?: move`) inserts an owned `Value` as it is; a plain value is serialized from a borrow,
/// which copies a `Value` deeply.
/// Keys keep the order written. The caller depends on `serde_json`; this crate does not.
#[macro_export]
macro_rules! json_object {
    (@insert $map:ident) => {};
    (@insert $map:ident .. $value:expr $(, $($rest:tt)*)?) => {
        if let ::serde_json::Value::Object(object) = $value {
            $map.extend(object);
        }
        $crate::json_object!(@insert $map $($($rest)*)?);
    };
    (@insert $map:ident $key:literal ?: move $value:expr $(, $($rest:tt)*)?) => {
        if let Some(value) = $value {
            $map.insert($key.into(), ::serde_json::Value::from(value));
        }
        $crate::json_object!(@insert $map $($($rest)*)?);
    };
    (@insert $map:ident $key:literal : move $value:expr $(, $($rest:tt)*)?) => {
        $map.insert($key.into(), ::serde_json::Value::from($value));
        $crate::json_object!(@insert $map $($($rest)*)?);
    };
    (@insert $map:ident $key:literal ?: $value:expr $(, $($rest:tt)*)?) => {
        if let Some(value) = $value {
            $map.insert($key.into(), ::serde_json::json!(value));
        }
        $crate::json_object!(@insert $map $($($rest)*)?);
    };
    (@insert $map:ident $key:literal : $value:expr $(, $($rest:tt)*)?) => {
        $map.insert($key.into(), ::serde_json::json!($value));
        $crate::json_object!(@insert $map $($($rest)*)?);
    };
    ($($body:tt)*) => {{
        #[allow(unused_mut)]
        let mut map = ::serde_json::Map::new();
        $crate::json_object!(@insert map $($body)*);
        ::serde_json::Value::Object(map)
    }};
}

#[cfg(test)]
mod tests {
    #[test]
    fn json_object_moves_owned_values() {
        let content = serde_json::Value::String("x".repeat(1024));
        let buffer = content.as_str().unwrap().as_ptr();
        let inner = json_object! { "content": move content };
        let outer = json_object! { "a"?: move None::<serde_json::Value>, "state"?: move Some(inner) };
        let outer = json_object! { "part": move outer };
        assert_eq!(outer["part"]["state"]["content"].as_str().unwrap().as_ptr(), buffer);
        assert_eq!(outer["part"].as_object().unwrap().len(), 1);
        let copied = json_object! { "part": outer };
        assert_ne!(copied["part"]["part"]["state"]["content"].as_str().unwrap().as_ptr(), buffer);
    }
}
