//! The configuration files as clients read them, and the few settings they change.
use super::super::{Reply, Shared, failure, invalid, terminal::Scope, unavailable};
use super::{LIMIT, Launch, NAMES, SYSTEM, directory, document::strict};
use arccode_jsonc::{Segment, modify};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

/// What a client shows or changes. The rest may hold keys, and one value of a wrong kind would keep a client
/// from reading all of it.
fn select(text: &str) -> Option<Value> {
    let Ok(Value::Object(all)) = serde_json::from_str::<Value>(&strict(text)) else {
        return None;
    };
    let mut info = pick(
        &all,
        &["shell", "default_agent", "username", "timezone"],
        Value::is_string,
    );
    info.extend(pick(&all, &["automations", "snapshots"], Value::is_boolean));
    let words = |own: &Value| {
        let list = own.as_array();
        list.is_some_and(|list| list.iter().all(Value::is_string))
    };
    info.extend(pick(&all, &["instructions", "skills"], words));
    let model = |own: &Value| {
        let named = |name: &str| own[name].is_string();
        own.is_string() || (named("providerID") && named("model"))
    };
    info.extend(pick(&all, &["model"], model));
    let mut agents = Map::new();
    if let Some(Value::String(small)) = all.get("small_model") {
        agents.insert("title".into(), json!({"model":small}));
    }
    for root in ["agent", "mode", "agents"] {
        for (id, own) in all
            .get(root)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let Some(own) = own.as_object() else {
                continue;
            };
            let mut agent = pick(own, &["model", "description", "mode"], Value::is_string);
            agent.extend(pick(own, &["disabled", "hidden"], Value::is_boolean));
            if let Some(Value::Bool(off)) = own.get("disable") {
                agent.insert("disabled".into(), json!(off));
            }
            if root == "mode" {
                agent.insert("mode".into(), json!("primary"));
            }
            if let (Some(Value::String(model)), Some(Value::String(variant))) =
                (agent.get_mut("model"), own.get("variant"))
            {
                *model = format!("{model}#{variant}");
            }
            let known = agents.entry(id.clone()).or_insert_with(|| json!({}));
            if let Some(known) = known.as_object_mut() {
                known.extend(agent);
            }
        }
    }
    if !agents.is_empty() {
        info.insert("agents".into(), agents.into());
    }
    let given = all.get("experimental").and_then(Value::as_object);
    let given = given.map(|given| pick(given, &["mcp_apps"], Value::is_boolean));
    if let Some(given) = given.filter(|given| !given.is_empty()) {
        info.insert("experimental".into(), given.into());
    }
    Some(info.into())
}

fn pick(all: &Map<String, Value>, names: &[&str], fits: fn(&Value) -> bool) -> Map<String, Value> {
    let found = names.iter().filter_map(|name| {
        let own = all.get(*name).filter(|own| fits(own))?;
        Some(((*name).to_owned(), own.clone()))
    });
    found.collect()
}

fn read(path: &Path) -> Option<String> {
    let info = fs::metadata(path).ok()?;
    let fits = info.is_file() && info.len() <= LIMIT;
    fits.then(|| fs::read_to_string(path).ok()).flatten()
}

pub fn own(launch: &Launch) -> Option<PathBuf> {
    let home = env::home_dir().filter(|home| home.is_absolute());
    launch
        .directory
        .clone()
        .or_else(|| home.as_deref().map(directory))
}

/// From the least to the most important. The first folder is the user's own.
fn entries(project: &Path, launch: &Launch) -> Vec<Value> {
    let document = |path: PathBuf| {
        let info = select(&read(&path)?)?;
        Some(json!({"type":"document","path":path,"info":info}))
    };
    let folder = |own: PathBuf| {
        let files = NAMES.map(|name| own.join(name));
        let files = files.into_iter().filter_map(document);
        let end = own.is_dir().then(|| json!({"type":"directory","path":own}));
        files.chain(end).collect::<Vec<_>>()
    };
    let user = own(launch);
    let mut above = project.ancestors().collect::<Vec<_>>();
    above.reverse();
    let mut found = user.clone().map_or(vec![], folder);
    found.extend(launch.file.clone().and_then(document));
    let direct = above.iter().filter(|own| Some(**own) != user.as_deref());
    let direct = direct.flat_map(|own| NAMES.map(|name| own.join(name)));
    found.extend(direct.filter_map(document));
    found.extend(above.iter().flat_map(|own| folder(own.join(".opencode"))));
    let system = launch.system.clone();
    found.extend(folder(system.unwrap_or_else(|| SYSTEM.into())));
    found
}

fn launch(host: &Shared) -> Option<Launch> {
    let opener = host.places.open.as_ref()?;
    opener.common.launch.clone()
}

pub async fn get(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let known = launch(&host);
    let directory = scope.select(&host).await?.feed.directory.clone();
    let work = move || known.map_or(vec![], |launch| entries(&directory, &launch));
    let data = tokio::task::spawn_blocking(work).await;
    Ok(Json(data.map_err(|_| unavailable())?.into()))
}

/// Folders and repositories a configuration adds to a project are not read yet, and `load` says so.
pub async fn references(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    Ok(Json(json!({"location":host.location(),"data":[]})))
}

/// Conversations of the first version were converted by the service before this one.
pub async fn migration() -> Json<Value> {
    Json(json!({"status":"completed"}))
}

/// Told apart from a setting that is not mentioned: `null` removes it.
fn given<'de, T: Deserialize<'de>, D: Deserializer<'de>>(own: D) -> Result<Option<T>, D::Error> {
    T::deserialize(own).map(Some)
}

#[derive(Deserialize)]
pub struct Agent {
    #[serde(default, deserialize_with = "given")]
    model: Option<Option<String>>,
}

#[derive(Deserialize, Default)]
pub struct Experimental {
    #[serde(default, deserialize_with = "given")]
    mcp_apps: Option<Option<bool>>,
}

#[derive(Deserialize)]
pub struct Patch {
    #[serde(default, deserialize_with = "given")]
    shell: Option<Option<String>>,
    #[serde(default)]
    agents: BTreeMap<String, Agent>,
    #[serde(default)]
    experimental: Experimental,
}

/// The text of a file, changed in place.
pub struct Edited(String);

impl Edited {
    pub fn all(&self) -> Value {
        serde_json::from_str(&strict(&self.0)).unwrap_or_default()
    }

    pub fn has(&self, path: &[&str]) -> bool {
        let all = self.all();
        let mut own = Some(&all);
        for name in path {
            own = own.and_then(|own| own.get(name));
        }
        own.is_some()
    }

    pub fn set(&mut self, path: &[&str], value: Option<&Value>) -> Result<(), String> {
        if value.is_none() && !self.has(path) {
            return Ok(());
        }
        let path = path.iter().map(|name| Segment::from(*name));
        let path = path.collect::<Vec<_>>();
        self.0 = modify(&self.0, &path, value).map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Removes a setting, then what held only it.
    pub fn clear(&mut self, path: &[&str]) -> Result<(), String> {
        self.set(path, None)?;
        for end in (1..path.len()).rev() {
            let all = self.all();
            let own = path[..end].iter().try_fold(&all, |own, name| own.get(name));
            if !own.is_some_and(|own| own.as_object().is_some_and(Map::is_empty)) {
                break;
            }
            self.set(&path[..end], None)?;
        }
        Ok(())
    }

    fn agent(&mut self, id: &str, model: Option<&str>) -> Result<(), String> {
        let native = self.has(&["agents", id]);
        // Files of older versions keep their form: a new entry would hide what is written there.
        let older = ["mode", "agent"].map(|root| (root, self.has(&[root, id])));
        let mut older = older
            .into_iter()
            .filter(|(_, has)| *has)
            .map(|(root, _)| root);
        let small = id == "title" && self.has(&["small_model"]);
        let Some(model) = model else {
            let kept = small || older.clone().any(|root| self.has(&[root, id, "model"]));
            if native && kept {
                return self.set(&["agents", id, "model"], None);
            }
            if native {
                return self.clear(&["agents", id, "model"]);
            }
            for root in older {
                self.set(&[root, id, "variant"], None)?;
                self.clear(&[root, id, "model"])?;
            }
            // Without its own entry it would take the small model.
            return if small {
                self.set(&["agents", id], Some(&json!({})))
            } else {
                Ok(())
            };
        };
        if let Some(root) = older.next().filter(|_| !native) {
            let (base, variant) = match model.split_once('#') {
                Some((base, variant)) => (base, Some(json!(variant))),
                None => (model, None),
            };
            self.set(&[root, id, "model"], Some(&json!(base)))?;
            return self.set(&[root, id, "variant"], variant.as_ref());
        }
        self.set(&["agents", id, "model"], Some(&json!(model)))
    }

    fn apply(&mut self, patch: Patch) -> Result<(), String> {
        if let Some(shell) = patch.shell {
            self.set(&["shell"], shell.map(Value::from).as_ref())?;
        }
        for (id, agent) in patch.agents {
            if let Some(model) = agent.model {
                self.agent(&id, model.as_deref())?;
            }
        }
        if let Some(apps) = patch.experimental.mcp_apps {
            self.set(
                &["experimental", "mcp_apps"],
                apps.map(Value::from).as_ref(),
            )?;
        }
        Ok(())
    }
}

/// The file of a folder that settings are written in, when there is one.
fn known(folder: &Path) -> Option<PathBuf> {
    let mut files = NAMES.iter().rev().map(|name| folder.join(name));
    files.find(|path| path.is_file())
}

/// What the file of a folder sets.
pub fn written(folder: &Path) -> Value {
    let text = known(folder).and_then(|path| read(&path));
    text.map_or(Value::Null, |text| Edited(text).all())
}

/// One change at a time.
pub static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Changes the file of a folder in place, with what the user wrote around.
pub fn edit(
    folder: &Path,
    change: impl FnOnce(&mut Edited) -> Result<(), String>,
) -> Result<(), String> {
    let known = known(folder);
    let path = known.clone().unwrap_or_else(|| folder.join(NAMES[1]));
    let text = match &known {
        Some(path) => read(path).ok_or("It cannot be read")?,
        None => "{}\n".into(),
    };
    if !serde_json::from_str::<Value>(&strict(&text)).is_ok_and(|own| own.is_object()) {
        return Err(format!("{} has an error to fix first", path.display()));
    }
    let mut edited = Edited(text);
    change(&mut edited)?;
    if !edited.0.ends_with('\n') {
        edited.0.push('\n');
    }
    // A link to a file kept elsewhere stays one.
    let path = path.canonicalize().unwrap_or_else(|_| path.clone());
    let save = || {
        let folder = path.parent().unwrap_or(folder);
        fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(edited.0.as_bytes())?;
        if let Ok(info) = fs::metadata(&path) {
            file.as_file().set_permissions(info.permissions())?;
        }
        file.as_file().sync_all()?;
        file.persist(&path).map_err(|failed| failed.error)
    };
    save()
        .map(|_| ())
        .map_err(|error: std::io::Error| error.to_string())
}

pub async fn update(
    State(host): State<Shared>,
    Json(patch): Json<Patch>,
) -> Result<StatusCode, super::super::Failure> {
    let folder = launch(&host).as_ref().and_then(own).ok_or_else(invalid)?;
    // It is finished even when the client leaves.
    let work = async move {
        let _turn = TURN.lock().await;
        let done = tokio::task::spawn_blocking(move || edit(&folder, |own| own.apply(patch)));
        let done = done.await;
        done.map_err(|_| unavailable())?.map_err(|text| {
            let text = format!("The configuration was not changed: {text}");
            failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text)
        })?;
        host.renew_all(None).await
    };
    tokio::spawn(work).await.map_err(|_| unavailable())??;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(text: &str, patch: Value) -> String {
        let mut edited = Edited(text.into());
        edited
            .apply(serde_json::from_value(patch).unwrap())
            .unwrap();
        edited.0
    }

    #[test]
    fn settings_change_in_place() {
        let text = "{\n  // mine\n  \"shell\": \"zsh\",\n  \"model\": \"a/b\"\n}\n";
        let done = changed(
            text,
            json!({"shell":"bash","agents":{"explore":{"model":"c/d#high"}}}),
        );
        assert!(
            done.contains("// mine") && done.contains("\"shell\": \"bash\""),
            "{done}"
        );
        let info = select(&done).unwrap();
        assert_eq!(info["agents"]["explore"]["model"], "c/d#high");
        let done = changed(
            &done,
            json!({"shell":null,"agents":{"explore":{"model":null}}}),
        );
        assert_eq!(select(&done), Some(json!({"model":"a/b"})));
        // What is not mentioned stays.
        assert_eq!(changed(text, json!({"agents":{"explore":{}}})), text);
    }

    #[test]
    fn older_files_keep_their_form() {
        let text = r#"{"small_model":"s/m","agent":{"plan":{"model":"a/b","variant":"low","prompt":"x"}}}"#;
        let info = select(text).unwrap();
        assert_eq!(info["agents"]["plan"]["model"], "a/b#low");
        assert_eq!(info["agents"]["title"]["model"], "s/m");
        let done = changed(text, json!({"agents":{"plan":{"model":"c/d"}}}));
        let all = Edited(done).all();
        assert_eq!(all["agent"]["plan"], json!({"model":"c/d","prompt":"x"}));
        assert_eq!(all.get("agents"), None);
        let done = changed(text, json!({"agents":{"title":{"model":null}}}));
        assert_eq!(Edited(done).all()["agents"]["title"], json!({}));
    }

    #[test]
    fn a_value_of_a_wrong_kind_and_keys_are_left_out() {
        let text = r#"{"shell":3,"model":{"x":1},"provider":{"p":{"options":{"apiKey":"k"}}},"snapshots":false}"#;
        assert_eq!(select(text), Some(json!({"snapshots":false})));
        assert_eq!(select("{"), None);
    }
}
