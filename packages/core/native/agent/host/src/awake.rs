//! Keeps the computer from falling asleep by itself while there is work, also once the app is closed.
//! The screen can still turn off, and closing the lid still puts it to sleep.
use super::{Shared, interactive::StateMap};
use std::{collections::BTreeSet, process::Stdio, time::Duration};
use tokio::process::{Child, Command};

const EVERY: Duration = Duration::from_secs(15);
const PROGRAM: &str = "/usr/bin/caffeinate";

/// Whether something goes on without waiting for the user.
fn works(host: &Shared, state: &StateMap) -> bool {
    let asked = host.forms.all();
    let asked = asked.iter().filter_map(|form| form["sessionID"].as_str());
    let asked = asked.collect::<BTreeSet<_>>();
    let mut working = state.working().into_iter();
    if working.any(|sid| !state.permissions.pending(&sid) && !asked.contains(sid.as_str())) {
        return true;
    }
    let mut places = host.others();
    places.push(host.clone());
    places.iter().any(|place| place.shells.busy())
}

fn hold() -> Option<Child> {
    let own = std::process::id().to_string();
    let mut child = Command::new(PROGRAM);
    // It ends with the service, even when that one crashes.
    child.args(["-i", "-w", &own]).kill_on_drop(true);
    let child = child.stdin(Stdio::null()).stdout(Stdio::null());
    child.stderr(Stdio::null()).spawn().ok()
}

pub async fn follow(host: Shared) {
    if !std::path::Path::new(PROGRAM).exists() {
        return;
    }
    let mut held = None::<Child>;
    loop {
        let Ok(lock) = host.live() else {
            return;
        };
        let busy = works(&host, &*lock.lock().await);
        let ended = held
            .as_mut()
            .is_some_and(|child| !matches!(child.try_wait(), Ok(None)));
        if ended || !busy {
            held = None;
        }
        if busy && held.is_none() {
            held = hold();
        }
        tokio::time::sleep(EVERY).await;
    }
}
