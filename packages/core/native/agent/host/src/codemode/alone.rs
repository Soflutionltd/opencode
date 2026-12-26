//! Programs that run when nobody watches, for automations. What one names is approved when the user is
//! there, so it can only call that. Behaves as `packages/core/src/automation/code.ts` does.
use super::{Inventory, NAME, Program, action, name, told_reason};
use crate::{
    Failure, Shared,
    access::{Access, Wanted, access, alone},
    agents,
    builtin::{Halt, approve},
    edits::{Effect, Rule},
    extensions::Tools,
    interactive::{Call, Kit},
    mcp::Offer,
    skills, studio, unavailable, websearch,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::time::Duration;

/// What a program may return and what it may log, in bytes.
pub const OUTPUT: usize = 32 * 1024;
/// What would let an automation approve others.
const FORBIDDEN: [&str; 5] = [
    "automation.create",
    "automation.update",
    "automation.pause",
    "automation.resume",
    "automation.delete",
];

#[derive(Deserialize)]
#[serde(untagged)]
enum Scan {
    Wrong { error: String },
    Read { tools: Vec<String>, fetch: bool },
}

pub enum Unready {
    /// The program can never run.
    Wrong(String),
    /// A tool it names is not there now.
    Missing(String),
    Ended(Failure),
}

impl From<Failure> for Unready {
    fn from(failure: Failure) -> Self {
        Self::Ended(failure)
    }
}

/// A program that can run, with what it can reach.
pub struct Plan {
    code: String,
    agent: String,
    tools: Tools,
    offer: Offer,
    inventory: Inventory,
    paths: Vec<String>,
    /// What it needs approval for, with what is told of each.
    actions: Vec<(String, Value)>,
}

/// What a program ended with.
pub struct End {
    pub value: Result<Value, String>,
    pub logs: Vec<String>,
}

async fn scan(code: &str) -> Result<(Vec<String>, bool), Unready> {
    let wrong = |text: &str| Unready::Wrong(text.into());
    let program = Program::start(&json!({"op":"scan","code":code}));
    let mut program = program.map_err(|_| wrong("The program could not be read"))?;
    let told = tokio::time::timeout(super::COMPILE, program.receive.recv()).await;
    let told = told.ok().flatten();
    let told = told.and_then(|line| serde_json::from_slice(&line).ok());
    match told {
        Some(Scan::Read { tools, fetch }) => Ok((tools, fetch)),
        Some(Scan::Wrong { error }) => Err(Unready::Wrong(error)),
        None => Err(wrong("The program could not be read")),
    }
}

/// Reads a program and finds the tools it names, as the agent of a conversation has them.
pub async fn plan(host: &Shared, sid: &str, code: &str) -> Result<Plan, Unready> {
    let (paths, fetch) = scan(code).await?;
    if let Some(own) = paths.iter().find(|own| FORBIDDEN.contains(&own.as_str())) {
        let reason = format!("Tool {own} cannot be used inside an automation");
        return Err(Unready::Wrong(reason));
    }
    let tools = Tools::load(&[]).await;
    let mut tools = tools.map_err(|_| unavailable())?;
    let own = access(host, sid).await?;
    let all = &mut tools.definitions;
    all.extend(arccode_tools::definitions());
    all.push(arccode_tools::shell::definition());
    if !skills::all(host).await?.is_empty() {
        all.push(skills::definition());
    }
    if websearch::offered(host).await? {
        all.push(websearch::definition());
    }
    let mut offer = Offer::default();
    if let Some(servers) = &host.mcp {
        servers.settle().await;
        let names = all.iter();
        let names = names.filter_map(|tool| tool["function"]["name"].as_str());
        offer = servers.offer(&names.collect::<Vec<_>>());
    }
    let kinds = studio::offered(host).await?;
    let inventory = Inventory::gather(host, &own, &offer, &kinds)?;
    all.extend(offer.definitions(true));
    all.extend(agents::definition(&host.setup.agents, &own)?);
    let mut plan = Plan {
        code: code.to_owned(),
        agent: own.agent,
        tools,
        offer,
        inventory,
        paths,
        actions: vec![(NAME.into(), json!({}))],
    };
    let mut actions = Vec::new();
    for path in &plan.paths {
        let id = name(&plan.kit(), &plan.inventory, path);
        let id = id.ok_or_else(|| Unready::Missing(path.clone()))?;
        let about = plan.offer.origin(&id);
        let about = about.map_or(json!({}), |name| json!({"arcMcp":name}));
        actions.push((action(&id).to_owned(), about));
    }
    if fetch {
        actions.push(("webfetch".into(), json!({})));
    }
    for (action, about) in actions {
        if plan.actions.iter().all(|(own, _)| *own != action) {
            plan.actions.push((action, about));
        }
    }
    Ok(plan)
}

/// The files that usually hold secrets, which always need somebody.
const SECRETS: [(&str, Effect); 3] = [
    ("*.env", Effect::Ask),
    ("*.env.*", Effect::Ask),
    ("*.env.example", Effect::Allow),
];

impl Plan {
    fn kit(&self) -> Kit<'_> {
        Kit::new(&self.tools, &self.offer, &self.agent, Some(&self.inventory))
    }

    /// What its approval allows. It stands for no rule about some resources only.
    fn grants(&self, own: &Access) -> Result<Vec<Rule>, Failure> {
        let mut grants = Vec::new();
        for (action, _) in &self.actions {
            let rule = |resource: &str, effect| Rule {
                action: action.clone(),
                resource: resource.into(),
                effect,
            };
            grants.push(rule("*", Effect::Allow));
            if action == "read" {
                grants.extend(SECRETS.map(|(resource, effect)| rule(resource, effect)));
            }
            grants.extend(own.scoped(action)?);
        }
        Ok(grants)
    }

    /// Why it would not be let run.
    async fn barred(&self, host: &Shared, sid: &str) -> Result<Option<String>, Failure> {
        let grants = self.grants(&access(host, sid).await?)?;
        let check = async {
            let own = access(host, sid).await?;
            for (action, about) in &self.actions {
                let wanted = Wanted {
                    action,
                    resources: &["*".into()],
                    save: &[],
                    metadata: about,
                };
                if let Some(reason) = own.refusal(&wanted)? {
                    return Ok(Some(reason));
                }
            }
            Ok(None)
        };
        alone(grants, check).await
    }

    /// Asks once for all it needs. Nothing is saved: only this program is approved.
    pub async fn authorize(
        &self,
        host: &Shared,
        sid: &str,
        caller: Option<(&str, &Call)>,
        about: &Value,
    ) -> Result<(), Halt> {
        let own = access(host, sid).await?;
        let mut asks = Vec::new();
        let mut settled = true;
        for (action, more) in &self.actions {
            let mut resources = vec!["*".to_owned()];
            for rule in own.scoped(action)? {
                if rule.effect == Effect::Ask && !resources.contains(&rule.resource) {
                    resources.push(rule.resource);
                }
            }
            let mut metadata = about.clone();
            metadata["code"] = json!(self.code);
            metadata["tools"] = json!(self.paths);
            if let Some(name) = more.get("arcMcp") {
                metadata["arcMcp"] = name.clone();
            }
            let wanted = Wanted {
                action,
                resources: &resources,
                save: &[],
                metadata: &metadata,
            };
            if let Some(reason) = own.refusal(&wanted)? {
                return Err(Halt::Refused(reason));
            }
            settled &= action == NAME || own.allows(&wanted)?;
            asks.push((action, resources, metadata));
        }
        for (action, resources, metadata) in &asks {
            // Approving one of its tools also approves running it.
            if *action == NAME && !settled {
                continue;
            }
            let wanted = Wanted {
                action,
                resources,
                save: &[],
                metadata,
            };
            match caller {
                Some((mid, call)) => approve(host, sid, mid, call, &wanted).await?,
                None if own.allows(&wanted)? => {}
                None => {
                    let resources = resources.join(", ");
                    let reason = format!("Permission denied: {action} ({resources})");
                    return Err(Halt::Refused(reason));
                }
            }
        }
        // Better told now than at each run.
        match self.barred(host, sid).await? {
            Some(reason) => Err(Halt::Refused(reason)),
            None => Ok(()),
        }
    }

    /// Runs it with nothing but what was approved. `None` when it took longer than `limit`.
    pub async fn run(
        &self,
        host: &Shared,
        sid: &str,
        mid: &str,
        input: Map<String, Value>,
        limit: Option<Duration>,
    ) -> Result<Option<End>, Failure> {
        let failed = |reason: String| {
            Ok(Some(End {
                value: Err(reason),
                logs: vec![],
            }))
        };
        // A rule added since still counts.
        if let Some(reason) = self.barred(host, sid).await? {
            return failed(reason);
        }
        let grants = self.grants(&access(host, sid).await?)?;
        let mut globals = input.clone();
        globals.insert("input".into(), input.into());
        globals.insert("sessionID".into(), json!(sid));
        let first = json!({"op":"run","code":self.code,"globals":globals,
            "tools":self.inventory.tree(Some(&self.paths))});
        let call = Call {
            id: format!("call_{mid}"),
            name: NAME.into(),
            input: json!({}),
        };
        let kit = self.kit();
        let work = super::run(
            host,
            (sid, mid, &call),
            host.tools.as_ref(),
            &kit,
            &first,
            Some(&self.paths),
        );
        let work = Box::pin(alone(grants, work));
        let ran = match limit {
            None => work.await,
            Some(limit) => match tokio::time::timeout(limit, work).await {
                Ok(ran) => ran,
                Err(_) => return Ok(None),
            },
        };
        let ran = match ran {
            Ok(ran) => ran,
            Err(error) => return failed(format!("The program could not start: {error}")),
        };
        let value = match ran.done.error {
            Some(error) => Err(told_reason(&error)),
            None if ran.done.value.to_string().len() > OUTPUT => Err(format!(
                "The automation's return value exceeded the {OUTPUT}-byte output limit; return a smaller value"
            )),
            None => Ok(ran.done.value),
        };
        Ok(Some(End {
            value,
            logs: ran.done.logs,
        }))
    }
}
