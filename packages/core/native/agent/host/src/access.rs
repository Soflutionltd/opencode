//! Decides what an action needs: the rules of the configuration and the session, what the user always
//! allows, and the access settings of ArcCode. Behaves as `packages/core/src/permission.ts` does.
use super::{
    Failure, Reply, Shared, browser,
    edits::{Effect, Rule, glob, rules},
    failure, invalid,
    policies::{BLOCKED, Policies, Tool},
    unavailable,
};
use arccode_server::permissions::{Accepted, Edit};
use arccode_settings::{
    DecisionInput, Review, decide, review,
    sensitive::{Lasting, covered, lasting},
    store::{self, Choice, Rules},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path as Folder, PathBuf},
    sync::Arc,
};

/// The access settings the user manages in ArcCode.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Control {
    folder: PathBuf,
    /// Only the launch profile may bind direct MCP accounts to project roots.
    pub direct: Option<Vec<super::mcp::Route>>,
    /// The profile whose MCP servers are managed for the user, so their tools need no approval.
    #[serde(default)]
    internal: bool,
}

/// What applies to every session of a project.
#[derive(Default)]
pub struct Settings {
    configured: Vec<Rule>,
    control: Option<Control>,
    policies: Policies,
}

impl Control {
    pub fn folder(&self) -> &Folder {
        &self.folder
    }
}

#[derive(PartialEq)]
pub enum HistoryAccount<'a> {
    Direct(&'a str),
    Internal(&'a Folder),
}

impl Settings {
    pub fn history_account(
        &self,
        directory: &Folder,
        personal_chat: bool,
    ) -> Option<HistoryAccount<'_>> {
        let control = self.control.as_ref()?;
        // The internal launcher owns one profile. Never infer a client binding from it.
        if personal_chat && control.internal && control.direct.is_none() {
            return Some(HistoryAccount::Internal(&control.folder));
        }
        let routes = control.direct.as_ref()?;
        let mut accounts = routes
            .iter()
            .filter_map(|route| route.account_at(directory));
        let only = accounts.next()?;
        accounts
            .next()
            .is_none()
            .then_some(HistoryAccount::Direct(only))
    }
    /// Where the choices of the user are, when ArcCode manages them.
    pub fn control(&self) -> Option<&Folder> {
        self.control.as_ref().map(Control::folder)
    }

    pub fn new(
        configured: Vec<Rule>,
        control: Option<Control>,
        policies: Policies,
    ) -> Result<Self, &'static str> {
        if control
            .as_ref()
            .is_some_and(|control| !control.folder.is_absolute())
        {
            return Err("access settings folder");
        }
        Ok(Self {
            configured,
            control,
            policies,
        })
    }

    /// Whether the user lets ArcCode remember things in this folder. Settings that cannot be read say no.
    pub async fn remembers(&self, directory: &Folder) -> bool {
        let Some(control) = self.control.clone() else {
            return false;
        };
        let project = store::folder(&control.folder, directory);
        let read = move || {
            let global = store::rules(&control.folder)?;
            Ok::<_, io::Error>(global.memory && store::rules(&project)?.memory)
        };
        match tokio::task::spawn_blocking(read).await {
            Ok(Ok(on)) => on,
            _ => {
                eprintln!("ArcCode could not read its memory settings");
                false
            }
        }
    }
}

/// Writes out the home folder in a rule about files. Commands are left as typed.
pub fn expand(rule: &mut Rule, home: Option<&Folder>) {
    if let Some(home) = home
        && matches!(rule.action.as_str(), "read" | "edit" | "external_directory")
        && let Some(rest) = ["~", "$HOME"]
            .iter()
            .find_map(|name| rule.resource.strip_prefix(name))
        && (rest.is_empty() || rest.starts_with('/'))
    {
        rule.resource = format!("{}{rest}", home.display());
    }
}

pub struct Wanted<'a> {
    pub action: &'a str,
    pub resources: &'a [String],
    /// What "always" would allow.
    pub save: &'a [String],
    pub metadata: &'a Value,
}

pub enum Verdict {
    Allow,
    Deny(String),
    /// The fields the request adds to what was asked.
    Ask {
        save: Vec<String>,
        metadata: Value,
        message: Option<String>,
    },
}

/// The choice that runs commands at once, where they can only change the project.
const PROTECTED: &str = "protected";

/// What the user always allows although ArcCode asks about it: a command letter for letter, or the
/// beginning of one. Neither is the action of a tool, so no rule reads them as a pattern.
pub const COMMAND: &str = "shell.command";
pub const PROGRAM: &str = "shell.program";

struct Controlled {
    folder: PathBuf,
    project: PathBuf,
    internal: bool,
    global: Rules,
    local: Rules,
    choice: Option<Choice>,
    /// The session whose choice it is.
    holder: String,
}

impl Controlled {
    /// `line` is the session and those it works for, the closest first.
    fn read(control: Control, project: PathBuf, line: &[String]) -> io::Result<Self> {
        let folder = store::folder(&control.folder, &project);
        let mut choice = Some(Choice::standard());
        let mut holder = line.last().cloned().unwrap_or_default();
        for (distance, session) in line.iter().enumerate() {
            if let Some(found) = store::choice(&control.folder, session)? {
                // A subagent has no choice of its own. It shares what the conversation that started it
                // approves without asking, except a custom choice.
                let shared = matches!(&*found.mode, "full" | "review" | PROTECTED);
                choice = (distance == 0 || shared).then_some(found);
                holder.clone_from(session);
                break;
            }
        }
        Ok(Self {
            global: store::rules(&control.folder)?,
            local: store::rules(&folder)?,
            choice,
            holder,
            project: folder,
            internal: control.internal && control.direct.is_none(),
            folder: control.folder,
        })
    }
}

tokio::task_local! {
    /// What was approved beforehand for work nobody watches.
    static GRANTED: Arc<[Rule]>;
}

/// Does work that asks nobody: what these rules do not allow is refused.
pub async fn alone<T>(rules: Vec<Rule>, work: impl Future<Output = T>) -> T {
    GRANTED.scope(rules.into(), work).await
}

/// Whether nobody watches this work.
pub fn unwatched() -> bool {
    GRANTED.try_with(|_| ()).is_ok()
}

/// Everything that decides for one session, read once for a call that checks several resources.
pub struct Access {
    pub agent: String,
    /// The only actions its agent is allowed, unless a rule says otherwise.
    only: Option<&'static [&'static str]>,
    rules: Vec<Rule>,
    saved: Vec<Rule>,
    policies: Policies,
    control: Option<Controlled>,
    /// How many of the rules are the user's own. Those after come with an attached browser.
    own: usize,
    /// Whether the tools of an attached browser are offered.
    pub browser: bool,
    /// What stands for the answers of the user when nobody is there.
    granted: Option<Arc<[Rule]>>,
    /// Whether a window of the user showed the choice that applies, so nobody has to confirm it again.
    accepted: bool,
}

pub async fn access(host: &Shared, sid: &str) -> Result<Access, Failure> {
    let (owner, project) = (sid.to_owned(), host.project.clone());
    let (standing, saved) = host
        .read(move |db| {
            let standing = db.standing(&owner).map_err(|_| unavailable())?;
            let standing = standing.ok_or_else(|| super::read::missing(&owner))?;
            let saved = db.saved_permissions(&project).map_err(|_| unavailable())?;
            Ok((standing, saved))
        })
        .await?;
    let agent = host.setup.agents.find(&standing.agent);
    let base = agent.iter().flat_map(|agent| agent.base.iter());
    let mut all = base
        .chain(&host.access.configured)
        .cloned()
        .collect::<Vec<_>>();
    all.extend(agent.iter().flat_map(|agent| agent.rules.iter().cloned()));
    if !standing.permissions.is_null() {
        let own = rules(&standing.permissions)?.into_iter();
        // The main server writes down what an attached browser allows. Here that ends with it.
        all.extend(own.filter(|rule| {
            let browser = (&*rule.action, &*rule.resource);
            rule.effect != Effect::Allow || !BROWSER.contains(&browser)
        }));
    }
    let own = all.len();
    let text = |item: &Value, key: &str| item[key].as_str().unwrap_or_default().to_owned();
    let saved = saved.iter().map(|item| Rule {
        action: text(item, "action"),
        resource: text(item, "resource"),
        effect: Effect::Allow,
    });
    let control = match host.access.control.clone() {
        None => None,
        Some(control) => {
            let project = host.feed.directory.clone();
            let mut line = standing.ancestors;
            line.insert(0, sid.to_owned());
            let read = move || Controlled::read(control, project, &line);
            let read = tokio::task::spawn_blocking(read).await;
            let read = read.map_err(|_| unavailable())?;
            // An unreadable choice is never taken as permission.
            Some(read.map_err(|_| {
                failure(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ServiceUnavailableError",
                    "Access settings cannot be read",
                )
            })?)
        }
    };
    let mut accepted = false;
    if let Some(own) = &control
        && let Some(choice) = &own.choice
    {
        let holder = own.holder.clone();
        let known = host.read(move |db| db.accepted_access(&holder).map_err(|_| unavailable()));
        accepted = known.await?.is_some_and(|known| {
            Some(known.revision) == choice.revision
                && known.mode == choice.mode
                && known.rules == choice.rules
        });
    }
    let mut access = Access {
        agent: standing.agent,
        // An agent that is gone can do nothing.
        only: agent.map_or(Some(&[]), |agent| agent.only),
        rules: all,
        saved: saved.collect(),
        policies: host.access.policies.clone(),
        control,
        own,
        browser: false,
        granted: GRANTED.try_with(Arc::clone).ok(),
        accepted,
    };
    access.browser = host.browsers.attached(sid) && !access.closed(browser::tools::ACTION)?;
    let effect = if access.browser {
        Effect::Allow
    } else {
        Effect::Deny
    };
    access.rules.extend(BROWSER.map(|(action, resource)| Rule {
        action: action.into(),
        resource: resource.into(),
        effect,
    }));
    Ok(access)
}

/// The tools of the browser, and the skill that explains them.
const BROWSER: [(&str, &str); 2] = [
    (browser::tools::ACTION, "*"),
    (super::skills::NAME, browser::SKILL),
];

/// Takes the access a window shows for a conversation. A choice on disk allows nothing before, since
/// a command could have written it.
pub async fn accept(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(own): Json<Accepted>,
) -> Result<StatusCode, Failure> {
    let modes = ["ask", PROTECTED, "review", "full", "custom"];
    let known = own.rules.iter();
    let mut known = known.map(|rule| matches!(&**rule, "allow" | "ask" | "deny"));
    if !sid.starts_with("ses_")
        || own.revision == 0
        || !modes.contains(&&*own.mode)
        || !known.all(|known| known)
    {
        return Err(invalid());
    }
    host.live()?;
    host.persist(move |db| db.accept_access(&sid, &own).map_err(|_| unavailable()))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether a pattern covers every resource.
fn universal(pattern: &str) -> bool {
    matches!(pattern.trim_start_matches('*'), "" | " *")
}

impl Access {
    /// Whether the agent cannot do this unless a rule allows it.
    fn withheld(&self, action: &str) -> bool {
        self.only.is_some_and(|only| !only.contains(&action))
    }

    /// Loading a skill, reading and searching the project needs no approval, except for files that usually hold
    /// secrets. Changes and paths outside the project always ask. ArcCode's settings ask for those
    /// themselves, so with them everything else starts allowed, as in the main server.
    fn initial(&self, action: &str, resource: &str) -> Effect {
        if self.withheld(action) {
            return Effect::Deny;
        }
        let name = resource.rsplit('/').next().unwrap_or(resource);
        let name = name.to_lowercase();
        let secret =
            (name.ends_with(".env") || name.contains(".env.")) && !name.ends_with(".env.example");
        if action == super::peers::ACTION || action == super::mcp::accounts::ACTION {
            return Effect::Ask;
        }
        let open = self.control.is_some()
            || matches!(
                action,
                "read" | "glob" | "grep" | "question" | "skill" | super::points::NAME
            );
        if open && !(action == "read" && secret) {
            Effect::Allow
        } else {
            Effect::Ask
        }
    }

    /// The last matching rule per resource. Deny wins across resources, and what the user always
    /// allows only settles what would ask.
    pub fn effect(&self, action: &str, resources: &[String]) -> Result<Effect, Failure> {
        self.weigh(action, resources, &self.saved, &[])
    }

    /// `granted` wins over the rules, `saved` only answers what they would ask.
    fn weigh(
        &self,
        action: &str,
        resources: &[String],
        saved: &[Rule],
        granted: &[Rule],
    ) -> Result<Effect, Failure> {
        let action = action.replace('\\', "/");
        let resources = resources
            .iter()
            .map(|value| value.replace('\\', "/"))
            .collect::<Vec<_>>();
        let mut effects = resources
            .iter()
            .map(|resource| self.initial(&action, resource))
            .collect::<Vec<_>>();
        let layers = [(&self.rules[..], false), (saved, true), (granted, false)];
        for (rule, saved) in layers
            .into_iter()
            .flat_map(|(rules, saved)| rules.iter().map(move |rule| (rule, saved)))
        {
            if !rule.covers(&action)? {
                continue;
            }
            let mut matchers = [None, None];
            for (resource, effect) in resources.iter().zip(&mut effects) {
                if saved && *effect != Effect::Ask {
                    continue;
                }
                let insensitive = super::edits::ignores_case(&action, resource);
                let slot = &mut matchers[usize::from(insensitive)];
                let matcher = match slot {
                    Some(matcher) => matcher,
                    None => slot.insert(glob(&rule.resource, insensitive)?),
                };
                if matcher.is_match(resource) {
                    *effect = rule.effect;
                }
            }
        }
        Ok(if effects.contains(&Effect::Deny) {
            Effect::Deny
        // No rule removes the confirmation for running an extension's tool.
        } else if action.starts_with("extension.") || effects.contains(&Effect::Ask) {
            Effect::Ask
        } else {
            Effect::Allow
        })
    }

    /// Whether the user's own rules deny a resource, and if so whether they deny every one.
    pub fn barred(&self, action: &str, resource: &str) -> Result<Option<bool>, Failure> {
        let mut last = None;
        for rule in &self.rules[..self.own] {
            if rule.covers(action)? && glob(&rule.resource, cfg!(windows))?.is_match(resource) {
                last = Some(rule);
            }
        }
        Ok(match last {
            Some(rule) if rule.effect == Effect::Deny => Some(rule.resource == "*"),
            None if self.withheld(action) => Some(true),
            _ => None,
        })
    }

    /// The rules about some resources of this action only that still count.
    pub fn scoped(&self, action: &str) -> Result<Vec<Rule>, Failure> {
        let mut scoped = Vec::new();
        for rule in &self.rules {
            if !rule.covers(action)? {
                continue;
            }
            if universal(&rule.resource) {
                scoped.clear();
            } else {
                scoped.push(rule.clone());
            }
        }
        Ok(scoped)
    }

    /// Why this is refused without asking anyone.
    pub fn refusal(&self, wanted: &Wanted) -> Result<Option<String>, Failure> {
        Ok(match self.judge(wanted)?.0 {
            Verdict::Deny(reason) => Some(reason),
            _ => None,
        })
    }

    /// Whether a rule may still deny this action for some resource.
    pub fn denies(&self, action: &str) -> Result<bool, Failure> {
        Ok(self.reach(action)?.1)
    }

    /// Whether no resource of this action can be allowed, so its tool is not worth offering.
    pub fn closed(&self, action: &str) -> Result<bool, Failure> {
        Ok(!self.reach(action)?.0)
    }

    /// Whether the rules leave some resource open, and whether they deny some.
    fn reach(&self, action: &str) -> Result<(bool, bool), Failure> {
        let denied = self.withheld(action);
        let (mut open, mut denied) = (!denied, denied);
        for rule in &self.rules {
            if !rule.covers(action)? {
                continue;
            }
            let denies = rule.effect == Effect::Deny;
            if universal(&rule.resource) {
                (open, denied) = (!denies, denies);
            } else {
                open |= !denies;
                denied |= denies;
            }
        }
        Ok((open, denied))
    }

    pub fn allows(&self, wanted: &Wanted) -> Result<bool, Failure> {
        Ok(matches!(self.judge(wanted)?.0, Verdict::Allow))
    }

    /// The verdict, with where it came from for the history.
    fn judge(&self, wanted: &Wanted) -> Result<(Verdict, String, String), Failure> {
        let Wanted {
            action,
            resources,
            metadata,
            ..
        } = *wanted;
        let unsaved = self.policies.unsaved(action, resources, wanted.save);
        let saved = if unsaved { &[][..] } else { &self.saved };
        let mut base = self.weigh(action, resources, saved, &[])?;
        let opaque = action == "shell" && metadata["reason"].is_string();
        let policy = self.policies.tool(action, resources, opaque);
        // A denial of the rules says which one.
        let forbidden = base != Effect::Deny && policy == Tool::Denied;
        let forced = base != Effect::Deny && policy == Tool::Ask;
        if forbidden {
            base = Effect::Deny;
        } else if forced {
            base = Effect::Ask;
        }
        // What the user decided about a tool of a connector, which its call carries.
        let decided = metadata[super::mcp::CHOICE].as_str();
        let decided = decided.filter(|_| metadata["arcMcp"].is_string());
        if decided == Some("block") {
            // It was offered before the user blocked it.
            let verdict = Verdict::Deny(format!("The user blocked {action} in the settings."));
            return Ok((verdict, action.into(), "global".into()));
        }
        let always = decided == Some("allow") && !forced;
        let asks = self.granted.as_ref().filter(|_| base == Effect::Ask);
        if let Some(granted) = asks.filter(|_| !always) {
            // What an administrator wants confirmed cannot be granted beforehand.
            if forced || self.weigh(action, resources, saved, granted)? != Effect::Allow {
                return Ok((nobody(action), action.into(), "engine".into()));
            }
            base = Effect::Allow;
        }
        let mut about = metadata.clone();
        if let Some(fields) = about.as_object_mut() {
            // Only this decision may ask the window for an automatic answer.
            fields.remove("arcReview");
            fields.remove("arcDefault");
            fields.remove("lasting");
        }
        // A pattern too long to be read back would stop every later check.
        let save = wanted.save.iter().all(|pattern| pattern.len() <= 512);
        let save = if save && !unsaved && !forced {
            wanted.save.to_vec()
        } else {
            vec![]
        };
        if forced {
            about["required"] = json!(true);
        }
        let blocked = || {
            if forbidden {
                return Verdict::Deny(BLOCKED.into());
            }
            let resources = resources.join(", ");
            Verdict::Deny(format!(
                "A rule of this session blocks {action} on {resources}."
            ))
        };
        let Some(control) = &self.control else {
            let verdict = match base {
                Effect::Allow => Verdict::Allow,
                Effect::Deny => blocked(),
                Effect::Ask => Verdict::Ask {
                    save,
                    metadata: about,
                    message: None,
                },
            };
            return Ok((verdict, action.into(), "engine".into()));
        };
        let target = store::target(action, metadata);
        let rule = decide(DecisionInput {
            root: &control.folder,
            global: control.global.layer(),
            local: control.local.layer(),
            action: &target,
            resources,
            internal: control.internal,
        });
        let (asked, origin) = (rule["effect"].as_str(), &rule["origin"]);
        let origin = origin.as_str().unwrap_or("engine");
        let required = forced || metadata["required"] == true;
        let choice = control.choice.as_ref();
        let outcome = review(Review {
            mode: choice.map(|choice| choice.mode.clone()),
            rules: choice.map(|choice| choice.rules.clone()),
            action: target.clone(),
            resources: resources.to_vec(),
            effect: asked.map(str::to_owned),
            origin: origin.into(),
            base: base.name().into(),
            mandatory: required,
            tool: action,
            metadata,
            granted: self.granted.is_some(),
        });
        let closed = matches!(outcome, "deny" | "reject");
        if decided == Some("ask") && !closed {
            if self.granted.is_some() {
                return Ok((nobody(action), target, "global".into()));
            }
            // Nothing to save, and no window answers it by itself.
            about["required"] = json!(true);
            let message = Some(format!("{target} (global)"));
            let verdict = Verdict::Ask {
                save: vec![],
                metadata: about,
                message,
            };
            return Ok((verdict, target, "global".into()));
        }
        let outcome = match always && !required && !closed {
            true => "allow",
            false => outcome,
        };
        let effect = match outcome {
            "deny" | "reject" => "deny",
            "allow" => "allow",
            // The approval given beforehand answers what ArcCode asks by itself, or what the
            // conversation always accepts. What the user wants to be asked needs the user.
            "delegate" if self.granted.is_some() => "allow",
            // It will run again when nobody watches: only full access covers that.
            "delegate"
                if self.accepted
                    && (metadata["unattended"] != true
                        || choice.is_some_and(|choice| choice.mode == "full")) =>
            {
                "allow"
            }
            "ask" if self.granted.is_some() && origin == "builtin" && !required => "allow",
            _ => "ask",
        };
        // What the user wrote a rule about only changes with that rule.
        let keeps = action == "shell"
            && matches!(outcome, "ask" | "confirm")
            && effect == "ask"
            && base == Effect::Allow
            && !required
            && !unsaved
            && metadata["unattended"] != true
            && self.granted.is_none()
            && !(asked == Some("ask") && matches!(origin, "global" | "project"));
        let command = metadata["command"].as_str().filter(|_| keeps);
        let keep = command.map(|command| {
            let reviews = self.accepted && choice.is_some_and(|choice| choice.mode == "review");
            let parts = if opaque { &[][..] } else { resources };
            // The same words do something else in another folder.
            let whole = match metadata["workdir"].as_str() {
                Some(place) => format!("cd {place:?} && {command}"),
                None => command.to_owned(),
            };
            let kept = |kind: &str| {
                let own = self.saved.iter().filter(|rule| rule.action == kind);
                own.map(|rule| rule.resource.clone()).collect::<Vec<_>>()
            };
            if kept(COMMAND).contains(&whole) || covered(command, parts, &kept(PROGRAM), reviews) {
                return None;
            }
            Some(match lasting(command, parts, wanted.save, reviews) {
                Lasting::Programs(own) => (PROGRAM, own),
                Lasting::Command(_) => (COMMAND, vec![whole]),
            })
        });
        let effect = if matches!(keep, Some(None)) {
            "allow"
        } else {
            effect
        };
        let origin = if matches!(outcome, "confirm" | "reject" | "delegate") {
            "conversation"
        } else if asked == Some(effect) {
            origin
        } else {
            "engine"
        };
        if effect == "ask" && self.granted.is_some() {
            return Ok((nobody(action), target, origin.into()));
        }
        let reason = format!("{target} ({origin})");
        let revision = choice.and_then(|choice| choice.revision);
        let revision = revision.filter(|revision| *revision != 0);
        let verdict = match (effect, revision) {
            ("allow", _) => Verdict::Allow,
            ("deny", _) if base == Effect::Deny => blocked(),
            ("deny", _) => Verdict::Deny(format!("Blocked by the access settings: {reason}")),
            // The window that holds the choice answers. Nothing is offered to save.
            (_, Some(revision)) if outcome == "delegate" => {
                if let Some(fields) = about.as_object_mut() {
                    fields.remove("required");
                }
                about["arcReview"] = json!(format!("{revision}:{target}"));
                Verdict::Ask {
                    save: vec![],
                    metadata: about,
                    message: None,
                }
            }
            _ if outcome == "ask" && base == Effect::Ask && asked != Some("ask") => Verdict::Ask {
                save,
                metadata: about,
                message: None,
            },
            _ => {
                about["required"] = json!(true);
                // ArcCode asks by itself: the user wrote no rule about it, so a client told to
                // approve everything may.
                if origin == "builtin" && !required && base != Effect::Ask {
                    about["arcDefault"] = json!(true);
                }
                let mut save = vec![];
                if let Some((kind, own)) = keep.flatten() {
                    about["lasting"] = json!(kind);
                    save = own;
                }
                Verdict::Ask {
                    save,
                    metadata: about,
                    message: Some(reason),
                }
            }
        };
        Ok((verdict, target, origin.into()))
    }

    /// Whether the user lets commands run at once where they are held back.
    pub fn protected(&self) -> bool {
        let choice = self.control.as_ref().and_then(|own| own.choice.as_ref());
        choice.is_some_and(|own| own.mode == PROTECTED) && super::cage::available()
    }

    /// Whether a command only waits for what ArcCode asks by itself, so that holding it back settles it.
    pub fn holds(&self, asks: &[arccode_tools::Ask]) -> Result<bool, Failure> {
        if !self.protected() || self.granted.is_some() {
            return Ok(false);
        }
        let mut waits = false;
        for ask in asks {
            let wanted = Wanted {
                action: ask.action,
                resources: &ask.resources,
                save: &ask.save,
                metadata: &ask.metadata,
            };
            match self.judge(&wanted)?.0 {
                Verdict::Allow => {}
                Verdict::Ask { metadata, .. } if metadata["arcDefault"] == true => waits = true,
                _ => return Ok(false),
            }
        }
        Ok(waits)
    }

    /// Notes what was decided in the history the settings page shows.
    pub async fn note(
        self,
        target: String,
        effect: &'static str,
        origin: String,
    ) -> Result<(), Failure> {
        let Some(control) = self.control else {
            return Ok(());
        };
        let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let note = move || {
            [control.project, control.folder]
                .iter()
                .try_for_each(|folder| store::record(folder, &time, &target, effect, &origin))
        };
        let noted = tokio::task::spawn_blocking(note).await;
        noted.map_err(|_| unavailable())?.map_err(|_| unavailable())
    }

    /// The verdict, noted in the history the settings page shows.
    pub async fn verdict(self, wanted: &Wanted<'_>) -> Result<Verdict, Failure> {
        let (verdict, target, origin) = self.judge(wanted)?;
        let effect = match &verdict {
            Verdict::Allow => "allow",
            Verdict::Deny(_) => "deny",
            Verdict::Ask { .. } => "ask",
        };
        self.note(target, effect, origin).await?;
        Ok(verdict)
    }
}

fn nobody(action: &str) -> Verdict {
    Verdict::Deny(format!(
        "Permission {action} needs approval, and nobody is present to give it"
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    #[serde(rename = "projectID")]
    project: Option<String>,
}

pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = host.at(scope.directory.as_deref()).await?;
    let project = scope.project.unwrap_or_else(|| host.project.clone());
    let saved = host
        .read(move |db| {
            // The settings page shows those of every project.
            let found = match &*project {
                "*" => db.every_permission(),
                own => db.saved_permissions(own),
            };
            found.map_err(|_| unavailable())
        })
        .await?;
    Ok(Json(json!({"data":saved})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    action: Option<String>,
    resource: Option<String>,
}

pub async fn update(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(change): Json<Change>,
) -> Reply {
    for text in [&change.action, &change.resource].into_iter().flatten() {
        glob(text, false)?;
    }
    let owner = key.clone();
    let edited = host
        .persist(move |db| {
            db.edit_permission(&owner, change.action, change.resource)
                .map_err(|_| unavailable())
        })
        .await?;
    match edited {
        Edit::Saved(value) => Ok(Json(json!({"data":value}))),
        Edit::Missing => Err(Failure(
            StatusCode::NOT_FOUND,
            json!({"_tag":"PermissionSavedNotFoundError","id":key,"message":format!("Saved permission not found: {key}")}),
        )),
        Edit::Taken { action, resource } => Err(Failure(
            StatusCode::CONFLICT,
            json!({"_tag":"ConflictError","resource":key,"message":format!("A saved permission already allows {action} for {resource}")}),
        )),
    }
}

pub async fn remove(
    State(host): State<Shared>,
    Path(key): Path<String>,
) -> Result<StatusCode, Failure> {
    if !key.starts_with("psv_") {
        return Err(invalid());
    }
    host.persist(move |db| db.remove_permission(&key).map_err(|_| unavailable()))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(action: &str, resource: &str, effect: Effect) -> Rule {
        Rule {
            action: action.into(),
            resource: resource.into(),
            effect,
        }
    }

    fn plain(rules: Vec<Rule>, saved: Vec<Rule>) -> Access {
        Access {
            agent: "build".into(),
            only: None,
            rules,
            saved,
            policies: Policies::default(),
            control: None,
            own: 0,
            browser: false,
            accepted: false,
            granted: None,
        }
    }

    #[test]
    fn only_secrets_changes_and_outside_paths_ask() {
        let access = plain(vec![], vec![]);
        for (action, resource, effect) in [
            ("read", "src/main.rs", Effect::Allow),
            ("read", ".env", Effect::Ask),
            ("read", "deploy/prod.env", Effect::Ask),
            ("read", ".env.local", Effect::Ask),
            ("read", ".env.example", Effect::Allow),
            ("read", "environment.ts", Effect::Allow),
            ("grep", ".env", Effect::Allow),
            ("glob", "**/*", Effect::Allow),
            ("edit", "src/main.rs", Effect::Ask),
            ("external_directory", "/tmp/*", Effect::Ask),
        ] {
            let found = access.effect(action, &[resource.into()]);
            assert!(
                found.is_ok_and(|found| found == effect),
                "{action} {resource}"
            );
        }
    }

    #[test]
    fn what_is_always_allowed_settles_requests_but_never_a_denial() {
        let access = plain(
            vec![rule("shell", "git push *", Effect::Deny)],
            vec![rule("shell", "git *", Effect::Allow)],
        );
        let check = |lines: &[&str]| {
            let lines = lines
                .iter()
                .map(|line| (*line).to_owned())
                .collect::<Vec<_>>();
            access.effect("shell", &lines).ok().unwrap()
        };
        assert_eq!(check(&["git status"]), Effect::Allow);
        assert_eq!(check(&["git status", "ls"]), Effect::Ask);
        assert_eq!(check(&["git status", "git push origin"]), Effect::Deny);
    }

    #[test]
    fn an_agent_with_few_actions_keeps_their_approvals_and_rules_can_add_one() {
        let explore = |rules| Access {
            only: super::super::agents::Agents::default()
                .find("explore")
                .unwrap()
                .only,
            ..plain(rules, vec![])
        };
        let check = |access: &Access, action: &str| {
            let closed = access.closed(action).ok().unwrap();
            let effect = access.effect(action, &["a".into()]).ok().unwrap();
            (closed, effect)
        };
        let access = explore(vec![]);
        assert_eq!(check(&access, "read"), (false, Effect::Allow));
        assert_eq!(check(&access, "shell"), (false, Effect::Ask));
        for action in ["edit", "subagent", "McpHub_call", "extension.greet"] {
            assert_eq!(check(&access, action), (true, Effect::Deny), "{action}");
        }
        let access = explore(vec![rule("edit", "a", Effect::Allow)]);
        assert_eq!(check(&access, "edit"), (false, Effect::Allow));
    }

    #[test]
    fn a_tool_is_closed_only_when_nothing_of_it_can_be_allowed() {
        let deny = |resource| rule("edit", resource, Effect::Deny);
        let closed = |rules| plain(rules, vec![]).closed("edit").ok().unwrap();
        assert!(!closed(vec![deny("src/*")]));
        assert!(closed(vec![deny("*"), deny("src/*")]));
        assert!(!closed(vec![deny("*"), rule("*", "a", Effect::Ask)]));
        assert!(!closed(vec![deny("*"), rule("*", "*", Effect::Allow)]));
    }
}
