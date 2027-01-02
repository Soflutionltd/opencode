//! What the settings show of a connector: its tools, what the user lets agents do with each, and how
//! much it serves. A choice is about the service, so it counts for all its accounts.
use super::{
    Config,
    accounts::{TURN, answer, apart, book, control, renew, rewrite, whole, wrong},
    links::{self, Book, Choice},
    offered,
};
use crate::{
    Reply, Shared, automations::main, builtin::Halt, invalid, library, library::figures,
    terminal::Scope, unavailable,
};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fs};

#[derive(Deserialize)]
struct Kept {
    tools: Vec<Value>,
}

/// What a tool is given, as far as it can be said in a few words.
fn fields(tool: &Value) -> Vec<Value> {
    let schema = &tool["inputSchema"];
    let needed = schema["required"].as_array();
    let fields = schema["properties"].as_object().into_iter().flatten();
    let fields = fields.map(|(name, own)| {
        let kind = match &own["type"] {
            // One that may be left empty says so after its real kind.
            Value::Array(kinds) => kinds.first().cloned().unwrap_or_default(),
            kind => kind.clone(),
        };
        json!({"name":name,"kind":kind,"about":own["description"],
            "needed":needed.is_some_and(|own| own.iter().any(|one| one == name))})
    });
    fields.collect()
}

/// The names the accounts of a connector have as servers, in any folder.
fn names<'a>(book: &'a Book, connector: Option<&'a str>) -> Vec<String> {
    let accounts = book.accounts.iter();
    let accounts = accounts.filter(|own| connector.is_none_or(|name| own.connector == name));
    let mut names = accounts
        .flat_map(|own| {
            let label = links::plain(&own.label);
            [own.connector.clone(), format!("{}-{label}", own.connector)]
        })
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    names
}

fn unknown(connector: &str) -> Halt {
    wrong(format!("No connector is called {connector:?}"))
}

pub async fn show(
    State(host): State<Shared>,
    Path(connector): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    let found = async {
        let (main, folder) = (main(&host).await?, control(&host)?);
        let book = book(folder.clone()).await?;
        let own = book
            .accounts
            .iter()
            .filter(|own| own.connector == connector);
        let own = own.collect::<Vec<_>>();
        let first = own.first().ok_or_else(|| unknown(&connector))?;
        let (url, command) = match &first.server {
            Config::Remote { url, .. } => (Some(&**url), &[][..]),
            Config::Local { command, .. } => (None, &command[..]),
        };
        let known = library::known(&main, url, command).await;
        let files = own.iter().map(|own| {
            let place = folder.join(links::FOLDER).join(&own.id);
            place.join(offered::FILE)
        });
        let files = files.collect::<Vec<_>>();
        let choices = book.tools.get(&connector).cloned().unwrap_or_default();
        let tools = apart(move || {
            let mut tools = BTreeMap::new();
            for file in files {
                let Ok(text) = fs::read(file) else {
                    continue;
                };
                let kept = serde_json::from_slice::<Kept>(&text).map_err(|_| unavailable())?;
                // One that is not offered to agents has nothing to decide.
                for tool in kept.tools.iter().filter(|own| !offered::hides(own)) {
                    let Some(name) = tool["name"].as_str() else {
                        continue;
                    };
                    let title = [&tool["title"], &tool["annotations"]["title"]];
                    let title = title.into_iter().find(|own| own.is_string());
                    tools.entry(name.to_owned()).or_insert_with(|| {
                        json!({"name":name,"title":title,"about":tool["description"],
                            "reads":links::reads(tool),"fields":fields(tool),"choice":choices.get(name)})
                    });
                }
            }
            Ok(tools.into_values().collect::<Vec<_>>())
        })
        .await?;
        Ok(json!({"tools":tools,"known":known}))
    };
    answer(found.await)
}

/// Apart from the rest, as it looks through the conversations.
pub async fn used(
    State(host): State<Shared>,
    Path(connector): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    let found = async {
        let book = book(control(&host)?).await?;
        let (own, every) = (names(&book, Some(&connector)), names(&book, None));
        Ok(figures::uses(&host, &own, &every).await?)
    };
    answer(found.await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chosen {
    /// By the name of the tool. Without a choice, the mode of the conversation decides again.
    tools: BTreeMap<String, Option<Choice>>,
}

pub async fn choose(
    State(host): State<Shared>,
    Path(connector): Path<String>,
    Query(scope): Query<Scope>,
    Json(chosen): Json<Chosen>,
) -> Reply {
    let host = scope.select(&host).await?;
    if chosen.tools.len() > 2_000 || chosen.tools.keys().any(|own| own.len() > 256) {
        return Err(invalid());
    }
    let done = async move {
        let (main, folder) = (main(&host).await?, control(&host)?);
        let turn = TURN.lock().await;
        apart(move || {
            let book = links::read(&folder).map_err(wrong)?;
            if !book.accounts.iter().any(|own| own.connector == connector) {
                return Err(unknown(&connector));
            }
            rewrite(&folder, |text| {
                let every = text.entry("tools").or_insert_with(|| json!({}));
                let every = every.as_object_mut().ok_or_else(unavailable)?;
                let own = every.entry(connector).or_insert_with(|| json!({}));
                let own = own.as_object_mut().ok_or_else(unavailable)?;
                for (name, choice) in chosen.tools {
                    match choice {
                        Some(choice) => own.insert(name, json!(choice)),
                        None => own.remove(&name),
                    };
                }
                every.retain(|_, own| own.as_object().is_some_and(|own| !own.is_empty()));
                Ok(())
            })
        })
        .await?;
        drop(turn);
        renew(&main).await;
        Ok(Value::Object(Map::new()))
    };
    answer(whole(done).await)
}
