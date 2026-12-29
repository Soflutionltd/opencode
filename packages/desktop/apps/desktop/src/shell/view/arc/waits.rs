//! What conversations wait for other than the user: a usage limit, a command in the background, the
//! checks or the review of the pull request they opened. The same reading of the pull requests puts
//! away the conversations whose work was merged, when the user chose so.
use super::*;
use crate::shell::navigation::{archive, model::{NavSession, Status}};
use opencode_kernel::{KernelBuilder, Slot};
use opencode_kit::model::{JobInfo, JobKind};
use rune::LocalTime;
use session_view::turn_errors::{date_time, short_time};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(60);
/// Seconds between two readings of the pull requests, and before the first one.
const EVERY: f64 = 300.0;
const EVERY_SHOWN: f64 = 60.0;
const FIRST: f64 = 15.0;
/// A command that ends at once is not worth a line.
const BRIEF: i64 = 60_000;
const LONGEST: usize = 80;

static STATE: Slot<State> = Slot::new();

#[derive(Default)]
struct State {
    links: HashMap<String, Link>,
    /// When the last reading started.
    at: Option<f64>,
    reading: bool,
    /// Changes with the limits and the commands, which are kept elsewhere.
    others: (u64, u64),
}

#[derive(serde::Deserialize, Clone, PartialEq)]
struct Link {
    #[serde(rename = "sessionID")]
    session: String,
    pulls: Vec<Pull>,
    /// At rest and read, with nothing planned.
    rest: bool,
    /// Already put away once for these pull requests.
    settled: bool,
}

#[derive(serde::Deserialize, Clone, PartialEq)]
struct Pull {
    number: u64,
    state: String,
    review: String,
    checks: Vec<Check>,
}

#[derive(serde::Deserialize, Clone, PartialEq)]
struct Check {
    name: String,
    state: String,
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&STATE);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.waits", read);
}

fn read(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    if s.window.is_settings() || !todo::offered(s) {
        return false;
    }
    let others = (resume::version(), s.working_jobs_version(crate::servers::runtime::active(s)));
    let state = s.kernel.slots.untracked(&STATE);
    if state.others != others {
        s.kernel.slots.get_mut(&STATE).others = others;
    }
    let state = s.kernel.slots.untracked(&STATE);
    let shown = todo::shown(s);
    let every = if shown { EVERY_SHOWN } else { EVERY };
    let Some(at) = state.at else {
        s.kernel.slots.get_mut(&STATE).at = Some(now + FIRST - EVERY);
        return false;
    };
    if state.reading {
        return false;
    }
    if now < at + every {
        if shown {
            tx.wake_after(Duration::from_secs_f64(at + every - now));
        }
        return false;
    }
    let state = s.kernel.slots.get_mut(&STATE);
    (state.at, state.reading) = (Some(now), true);
    let server = crate::servers::runtime::active(s).clone();
    s.job_async(move |own| async move {
        let reply = own.get_within("/api/experimental/session/pulls", PATIENCE).await;
        // Without an answer, what was known stays.
        let links = reply.ok().and_then(|own| serde_json::from_value::<Vec<Link>>(own["data"].clone()).ok());
        Box::new(move |s: &mut App, tx: &mut Tx| {
            s.kernel.slots.get_mut(&STATE).reading = false;
            let Some(links) = links else { return };
            let merged = links.iter().filter(|own| own.rest && !own.settled && !own.pulls.is_empty());
            let merged = merged.filter(|own| own.pulls.iter().all(|pull| pull.state == "merged"));
            let merged = merged.map(|own| own.session.clone()).collect::<Vec<_>>();
            let links = links.into_iter().map(|own| (own.session.clone(), own)).collect();
            if s.kernel.slots.untracked(&STATE).links != links {
                s.kernel.slots.get_mut(&STATE).links = links;
                tx.instant();
            }
            if rune::Tracked::untracked(&s.settings).archive_merged && s.can_write() {
                let gone = archive::put_away(s, &server, &merged, tx);
                settle(s, gone);
            }
        }) as crate::jobs::Apply
    });
    false
}

/// One the user brings back stays: the service is told that it was put away for this.
fn settle(s: &mut App, gone: Vec<String>) {
    for id in gone {
        s.job_async(move |server| async move {
            // Untold, it would only be put away once more.
            drop(server.write("POST", &format!("/api/experimental/session/{id}/pulls/settled"), None).await);
            Box::new(|_: &mut App, _: &mut Tx| {}) as crate::jobs::Apply
        });
    }
}

/// What the conversations of a server wait for, read once for a whole list.
pub(super) struct Waits<'a> {
    limits: BTreeMap<String, i64>,
    /// The oldest command in the background of each conversation whose agent does nothing else.
    commands: HashMap<&'a str, &'a JobInfo>,
    links: &'a HashMap<String, Link>,
}

pub(super) enum Wait {
    /// It goes on by itself: nothing to do.
    Other(String),
    /// It is stuck until the user has it dealt with.
    Broken(String),
}

pub(super) fn all(s: &App) -> Waits<'_> {
    let state = s.kernel.slots.get(&STATE);
    let busy = s.running.iter().map(|id| s.root_of(id)).collect::<HashSet<_>>();
    let mut commands: HashMap<&str, &JobInfo> = HashMap::new();
    for job in s.working_jobs_on(crate::servers::runtime::active(s)) {
        let root = s.root_of(&job.session_id);
        if busy.contains(root) || s.now_minute_ms() - job.time.started < BRIEF {
            continue;
        }
        let known = commands.entry(root).or_insert(job);
        if job.time.started < known.time.started {
            *known = job;
        }
    }
    Waits { limits: resume::planned(), commands, links: &state.links }
}

impl Waits<'_> {
    pub(super) fn of(&self, s: &App, own: &NavSession) -> Option<Wait> {
        if let Some(at) = self.limits.get(&*own.id).filter(|_| !matches!(own.status, Status::Working)) {
            let (time, today) = (LocalTime::at(*at), LocalTime::at(s.now_minute_ms()));
            let same_day = (time.year, time.month, time.day) == (today.year, today.month, today.day);
            let when = if same_day { short_time(time) } else { date_time(time) };
            let said = tr("Usage limit reached, resumes:", "Limite d’abonnement atteinte, reprise prévue :");
            return Some(Wait::Other(format!("{said} {when}")));
        }
        match own.status {
            Status::Working => self.commands.get(&*own.id).map(|job| Wait::Other(command(job))),
            // A reply not read yet comes first.
            Status::Idle => self.links.get(&*own.id).and_then(pull),
            _ => None,
        }
    }
}

fn command(job: &JobInfo) -> String {
    let said = tr("A command is running:", "Une commande tourne encore :");
    let line = match &job.kind {
        JobKind::Shell { command, .. } => command.lines().find(|line| !line.trim().is_empty()),
        _ => None,
    };
    let line = job.title.as_deref().or(line).unwrap_or(tr("a program", "un programme")).trim();
    let mut line = line.chars();
    let start = line.by_ref().take(LONGEST).collect::<String>();
    let more = if line.next().is_some() { "…" } else { "" };
    format!("{said} {start}{more}")
}

fn pull(link: &Link) -> Option<Wait> {
    let live = || link.pulls.iter().filter(|own| matches!(own.state.as_str(), "open" | "draft"));
    let with = |own: &Pull, state: &str| own.checks.iter().filter(|check| check.state == state).count();
    if let Some(own) = live().find(|own| with(own, "running") > 0) {
        let (done, all) = (own.checks.len() - with(own, "running"), own.checks.len());
        return Some(Wait::Other(format!(
            "{} {done}/{all}",
            tr("Checks are running on GitHub, done:", "Vérifications en cours sur GitHub, terminées :"),
        )));
    }
    if let Some(own) = live().find(|own| with(own, "failed") > 0) {
        let names = own.checks.iter().filter(|check| check.state == "failed").map(|check| check.name.as_str());
        let names = names.take(3).collect::<Vec<_>>().join(", ");
        let said = tr("Failed checks on pull request", "Vérifications en échec sur la demande de fusion");
        return Some(Wait::Broken(format!("{said} #{} : {names}", own.number).replace(" : ", tr(": ", " : "))));
    }
    if let Some(own) = live().find(|own| own.review == "changes") {
        let said = tr("Reviewers ask for changes on pull request", "Des changements sont demandés sur la demande de fusion");
        return Some(Wait::Broken(format!("{said} #{}", own.number)));
    }
    let own = live().find(|own| own.review == "required" && own.state == "open")?;
    let said = tr("Waiting for a review of pull request", "En attente d’une relecture de la demande de fusion");
    Some(Wait::Other(format!("{said} #{}", own.number)))
}
