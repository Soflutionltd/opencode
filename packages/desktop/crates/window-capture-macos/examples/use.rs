//! `use <app> [action…]`: reads the window of an app, does what the arguments say, reads it again.
//! Actions: `click:3`, `at:10,20`, `type:3=words`, `keys:cmd+s`, `menu:File/Save`, `scroll:1`.
#[cfg(target_os = "macos")]
fn main() {
    use std::sync::atomic::AtomicBool;
    use window_capture_macos::apps;
    use window_capture_macos::control::{Action, Failure, Operator, Place, Seen};
    let say = |failure: Failure| match failure {
        Failure::NotAllowed => "Accessibility is not granted".to_owned(),
        Failure::Stopped => "stopped".to_owned(),
        Failure::Other(reason) => reason,
    };
    let mut words = std::env::args().skip(1);
    let Some(app) = words.next().and_then(|name| apps::find(&name)) else { return println!("No such app") };
    println!("{app:?} forbidden {} running {:?}", apps::forbidden(&app.id), apps::running(&app));
    let actions: Vec<Action> = words
        .filter_map(|word| {
            let (kind, rest) = word.split_once(':')?;
            Some(match kind {
                "click" => Action::Click { place: Place::Element(rest.parse().ok()?), double: false, right: false },
                "at" => {
                    let (x, y) = rest.split_once(',')?;
                    Action::Click { place: Place::At(x.parse().ok()?, y.parse().ok()?), double: false, right: false }
                }
                "type" => {
                    let (field, text) = rest.split_once('=')?;
                    Action::Type { field: field.parse().ok(), text: text.to_owned() }
                }
                "keys" => Action::Keys(rest.to_owned()),
                "menu" => Action::Menu(rest.split('/').map(str::to_owned).collect()),
                "scroll" => Action::Scroll { place: None, pages: rest.parse().ok()? },
                _ => return None,
            })
        })
        .collect();
    let stop = AtomicBool::new(false);
    let mut operator = Operator::default();
    let show = |seen: Result<Seen, Failure>| match seen {
        Ok(seen) => {
            println!("{}\nimage {:?} bytes", seen.text, seen.image.as_ref().map(Vec::len));
            if let Some(image) = seen.image {
                std::fs::write(std::env::temp_dir().join("use.jpg"), image).ok();
            }
        }
        Err(failure) => println!("{}", say(failure)),
    };
    let start = std::time::Instant::now();
    show(operator.look(&app, None, true, &stop));
    println!("{} ms", start.elapsed().as_millis());
    if actions.is_empty() {
        return;
    }
    if let Err((done, failure)) = operator.act(&app, &actions, &stop, |_| {}) {
        println!("after {done}: {}", say(failure));
    }
    show(operator.look(&app, None, true, &stop));
}

#[cfg(not(target_os = "macos"))]
fn main() {}
