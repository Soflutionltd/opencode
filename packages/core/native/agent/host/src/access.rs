//! Decides what an action needs: the rules of the configuration and the session, what the user always
//! allows, and the access settings of ArcCode. Behaves as `packages/core/src/permission.ts` does.
use super::{
    Failure, Reply, Shared,
    edits::{Effect, Rule, glob, rules},
    failure, invalid, unavailable,
};
use arccode_server::permissions::Edit;
use arccode_settings::{
    DecisionInput, Review, decide, review,
    store::{self, Choice, Rules},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io, path::PathBuf};

/// The access settings the user manages in ArcCode.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Control {
    folder: PathBuf,
    /// The profile whose MCP servers are managed for the user, so their tools need no approval.
    #[serde(default)]
    internal: bool,
}

/// What applies to every session of a project.
#[derive(Default)]
pub struct Settings {
    configured: Vec<Rule>,
    control: Option<Control>,
}

impl Settings {
    pub fn new(configured: Option<Value>, control: Option<Control>) -> Result<Self, &'static str> {
        if control
            .as_ref()
            .is_some_and(|control| !control.folder.is_absolute())
        {
            return Err("access settings folder");
        }
        let mut configured = configured
            .map(|value| rules(&value))
            .transpose()
            .map_err(|_| "permissions")?
            .unwrap_or_default();
        let home = std::env::home_dir().filter(|home| home.is_absolute());
        for rule in &mut configured {
            if let Some(home) = &home
                && matches!(rule.action.as_str(), "read" | "edit" | "external_directory")
                && let Some(rest) = ["~", "$HOME"]
                    .iter()
                    .find_map(|name| rule.resource.strip_prefix(name))
                && (rest.is_empty() || rest.starts_with('/'))
            {
                rule.resource = format!("{}{rest}", home.display());
            }
        }
        Ok(Self {
            configured,
            control,
        })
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

struct Controlled {
    folder: PathBuf,
    project: PathBuf,
    internal: bool,
    global: Rules,
    local: Rules,
    choice: Option<Choice>,
}

impl Controlled {
    fn read(control: Control, project: PathBuf, session: &str) -> io::Result<Self> {
        let folder = store::folder(&control.folder, &project);
        Ok(Self {
            global: store::rules(&control.folder)?,
            local: store::rules(&folder)?,
            choice: store::choice(&control.folder, session)?,
            project: folder,
            internal: control.internal,
            folder: control.folder,
        })
    }
}

/// Everything that decides for one session, read once for a call that checks several resources.
pub struct Access {
    rules: Vec<Rule>,
    saved: Vec<Rule>,
    control: Option<Controlled>,
}

pub async fn access(host: &Shared, sid: &str) -> Result<Access, Failure> {
    let (owner, project) = (sid.to_owned(), host.project.clone());
    let (session, saved) = host
        .read(move |db| {
            let rules = db.session_permissions(&owner).map_err(|_| unavailable())?;
            let rules = rules.ok_or_else(|| super::read::missing(&owner))?;
            let saved = db.saved_permissions(&project).map_err(|_| unavailable())?;
            Ok((rules, saved))
        })
        .await?;
    let mut all = host.access.configured.clone();
    if !session.is_null() {
        all.extend(rules(&session)?);
    }
    let text = |item: &Value, key: &str| item[key].as_str().unwrap_or_default().to_owned();
    let saved = saved.iter().map(|item| Rule {
        action: text(item, "action"),
        resource: text(item, "resource"),
        effect: Effect::Allow,
    });
    let control = match host.access.control.clone() {
        None => None,
        Some(control) => {
            let (project, sid) = (host.feed.directory.clone(), sid.to_owned());
            let read = move || Controlled::read(control, project, &sid);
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
    Ok(Access {
        rules: all,
        saved: saved.collect(),
        control,
    })
}

impl Access {
    /// Reading and searching the project needs no approval, except for files that usually hold
    /// secrets. Changes and paths outside the project always ask. ArcCode's settings ask for those
    /// themselves, so with them everything else starts allowed, as in the main server.
    fn initial(&self, action: &str, resource: &str) -> Effect {
        let name = resource.rsplit('/').next().unwrap_or(resource);
        let name = name.to_lowercase();
        let secret =
            (name.ends_with(".env") || name.contains(".env.")) && !name.ends_with(".env.example");
        let open = self.control.is_some() || matches!(action, "read" | "glob" | "grep");
        if open && !(action == "read" && secret) {
            Effect::Allow
        } else {
            Effect::Ask
        }
    }

    /// The last matching rule per resource. Deny wins across resources, and what the user always
    /// allows only settles what would ask.
    fn effect(&self, action: &str, resources: &[String]) -> Result<Effect, Failure> {
        let action = action.replace('\\', "/");
        let resources = resources
            .iter()
            .map(|value| value.replace('\\', "/"))
            .collect::<Vec<_>>();
        let mut effects = resources
            .iter()
            .map(|resource| self.initial(&action, resource))
            .collect::<Vec<_>>();
        let layers = [(&self.rules, false), (&self.saved, true)];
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
        let (mut open, mut denied) = (true, false);
        for rule in &self.rules {
            if !rule.covers(action)? {
                continue;
            }
            let denies = rule.effect == Effect::Deny;
            if matches!(rule.resource.trim_start_matches('*'), "" | " *") {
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
        let base = self.effect(action, resources)?;
        let mut about = metadata.clone();
        if let Some(fields) = about.as_object_mut() {
            // Only this decision may ask the window for an automatic answer.
            fields.remove("arcReview");
        }
        // A pattern too long to be read back would stop every later check.
        let save = wanted.save.iter().all(|pattern| pattern.len() <= 512);
        let save = if save { wanted.save.to_vec() } else { vec![] };
        let blocked = || {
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
        let required = metadata["required"] == true;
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
        });
        let effect = match outcome {
            "deny" | "reject" => "deny",
            "allow" => "allow",
            _ => "ask",
        };
        let origin = if matches!(outcome, "confirm" | "reject" | "delegate") {
            "conversation"
        } else if asked == Some(effect) {
            origin
        } else {
            "engine"
        };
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
                Verdict::Ask {
                    save: vec![],
                    metadata: about,
                    message: Some(reason),
                }
            }
        };
        Ok((verdict, target, origin.into()))
    }

    /// The verdict, noted in the history the settings page shows.
    pub async fn verdict(self, wanted: &Wanted<'_>) -> Result<Verdict, Failure> {
        let (verdict, target, origin) = self.judge(wanted)?;
        let effect = match &verdict {
            Verdict::Allow => "allow",
            Verdict::Deny(_) => "deny",
            Verdict::Ask { .. } => "ask",
        };
        if let Some(control) = self.control {
            let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let note = move || {
                [control.project, control.folder]
                    .iter()
                    .try_for_each(|folder| store::record(folder, &time, &target, effect, &origin))
            };
            let noted = tokio::task::spawn_blocking(note).await;
            noted
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?;
        }
        Ok(verdict)
    }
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
    let host = host.at(scope.directory.as_deref())?;
    let project = scope.project.unwrap_or_else(|| host.project.clone());
    let saved = host
        .read(move |db| db.saved_permissions(&project).map_err(|_| unavailable()))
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
            rules,
            saved,
            control: None,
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
    fn a_tool_is_closed_only_when_nothing_of_it_can_be_allowed() {
        let deny = |resource| rule("edit", resource, Effect::Deny);
        let closed = |rules| plain(rules, vec![]).closed("edit").ok().unwrap();
        assert!(!closed(vec![deny("src/*")]));
        assert!(closed(vec![deny("*"), deny("src/*")]));
        assert!(!closed(vec![deny("*"), rule("*", "a", Effect::Ask)]));
        assert!(!closed(vec![deny("*"), rule("*", "*", Effect::Allow)]));
    }
}
