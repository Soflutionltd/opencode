//! What agents may do with the apps of a Mac. The crate itself holds no tests by project rule.

use window_capture_macos::{apps, keys};

#[test]
fn what_holds_secrets_or_runs_commands_is_never_used() {
    for id in [
        "com.apple.Passwords",
        "com.1password.1password",
        "com.localvault.desktop",
        "com.apple.Terminal",
        "dev.warp.Warp-Stable",
        "com.soflution.opencode.live",
        "com.apple.systempreferences",
    ] {
        assert!(apps::forbidden(id), "{id}");
    }
    for id in [
        "com.apple.calculator",
        "com.apple.Notes",
        "com.localvaults.game",
        "com.apple.TextEdit",
    ] {
        assert!(!apps::forbidden(id), "{id}");
    }
}

#[test]
fn an_app_is_found_by_any_of_its_names() {
    let found = apps::find("calculator.app");
    assert_eq!(
        found.as_ref().map(|own| own.id.as_str()),
        Some("com.apple.calculator")
    );
    let name = found
        .as_ref()
        .map(|own| own.name.clone())
        .unwrap_or_default();
    for other in [
        "com.apple.calculator",
        "/System/Applications/Calculator.app",
        &name,
    ] {
        assert_eq!(apps::find(other), found, "{other}");
    }
    assert_eq!(apps::find("no such app at all"), None);
    assert_eq!(apps::find("  "), None);
}

#[test]
fn chords_are_read_in_any_order() {
    let save = keys::parse("shift+cmd+S");
    assert_eq!(
        save.as_ref()
            .map(|own| (own.command, own.letter, own.marks()))
            .ok(),
        Some((true, Some('s'), 1))
    );
    assert_eq!(keys::parse("cmd+shift+s"), save);
    assert_eq!(keys::parse("cmd++").map(|own| own.letter), Ok(Some('+')));
    assert_eq!(
        keys::parse("Return").map(|own| (own.letter, own.marks())),
        Ok((None, 0))
    );
    for wrong in ["", "cmd", "a+b", "f99"] {
        assert!(keys::parse(wrong).is_err(), "{wrong:?}");
    }
}
