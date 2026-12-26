use arccode_agent_runtime::extension::Worker;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

type Result<T> = std::result::Result<T, &'static str>;

pub struct Source {
    path: PathBuf,
    bundle: Result<Bundle>,
}

impl Source {
    pub fn label(&self) -> String {
        self.path.display().to_string()
    }
}

struct Bundle {
    text: String,
    modules: BTreeMap<String, String>,
    legacy_id: String,
}

pub struct Tools {
    ids: Vec<String>,
    states: Vec<Value>,
    workers: Vec<Worker>,
    routes: BTreeMap<String, usize>,
    pub definitions: Vec<Value>,
}
async fn exchange(worker: &Worker, packet: Value) -> Result<Value> {
    let reply = worker.request(&packet.to_string()).await?;
    serde_json::from_str(&reply).map_err(|_| "Invalid response")
}
impl Tools {
    pub async fn load(sources: &[Source]) -> Result<Self> {
        let mut tools = Self {
            ids: vec![],
            states: vec![],
            workers: vec![],
            routes: BTreeMap::new(),
            definitions: vec![],
        };
        if sources.is_empty() {
            return Ok(tools);
        }
        let exe = std::env::current_exe()
            .map_err(|_| "Executable unavailable")?
            .with_file_name("arccode-extension");
        for source in sources {
            let mut item =
                json!({"source":{"type":"local","path":source.path},"features":{"server":true}});
            match tools.activate(source, &exe).await {
                Ok(key) => {
                    item["id"] = json!(key);
                    item["state"] = json!({"status":"active"});
                }
                Err(error) => item["state"] = json!({"status":"failed","error":error}),
            }
            tools.states.push(item);
        }
        Ok(tools)
    }
    async fn activate(&mut self, source: &Source, exe: &std::path::Path) -> Result<String> {
        let source = source.bundle.as_ref().map_err(|error| *error)?;
        let worker = Worker::spawn(exe)?;
        let info = exchange(
            &worker,
            json!({"op":"open","source":source.text,"modules":source.modules,"legacy_id":source.legacy_id}),
        )
        .await?;
        let key = info["id"].as_str().ok_or("Missing identity")?.to_owned();
        if self.ids.contains(&key) {
            return Err("Duplicate extension");
        }
        let registered = exchange(&worker, json!({"op":"setup","options":{}})).await?;
        let mut entries = BTreeMap::new();
        for tool in registered["tools"].as_array().ok_or("Missing tools")? {
            let name = tool["name"].as_str().ok_or("Invalid tool")?;
            if arccode_tools::NAMES.contains(&name)
                || name == super::agents::NAME
                || self.routes.contains_key(name)
                || entries.insert(name, tool).is_some()
            {
                return Err("Duplicate tool");
            }
        }
        // Publish the entire registration at once. A failed plugin owns no routes.
        for (name, tool) in entries {
            self.routes.insert(name.into(), self.workers.len());
            self.definitions.push(json!({"type":"function","function":{"name":name,"description":tool["description"],"parameters":tool["input"]}}));
        }
        self.ids.push(key.clone());
        self.workers.push(worker);
        Ok(key)
    }
    pub fn has(&self, name: &str) -> bool {
        self.routes.contains_key(name)
    }
    pub fn has_active(&self) -> bool {
        !self.workers.is_empty()
    }
    pub async fn call(&self, name: &str, input: &Value, context: Value) -> Result<String> {
        let index = *self.routes.get(name).ok_or("Unknown tool")?;
        let reply = exchange(
            &self.workers[index],
            json!({"op":"call","name":name,"input":input,"context":context}),
        )
        .await?;
        reply["content"]
            .as_str()
            .map(String::from)
            .ok_or("Missing result")
    }
    pub async fn close(self) -> Result<()> {
        for worker in self.workers {
            worker.close().await?;
        }
        Ok(())
    }
}

pub fn sources(files: &[PathBuf], policies: &super::policies::Policies) -> Result<Vec<Source>> {
    if files.len() > 8 {
        return Err("Too many extensions");
    }
    Ok(files
        .iter()
        .filter(|path| !policies.plugin(path))
        .map(|path| Source {
            path: path.clone(),
            bundle: package::source(path),
        })
        .collect())
}

mod package;

pub async fn inventory(host: super::Shared) {
    let mut stop = host.feed.stop.subscribe();
    let probe = async {
        let mut tools = Tools::load(&host.sources).await?;
        let items = std::mem::take(&mut tools.states);
        tools.close().await?;
        Ok::<_, &'static str>(items)
    };
    let items = tokio::select! {
        _=stop.wait_for(|done|*done)=>return,
        state=probe=>state.unwrap_or_else(|error|host.sources.iter().map(|source|json!({"source":{"type":"local","path":source.path},"features":{"server":true},"state":{"status":"failed","error":error}})).collect()),
    };
    if host.plugins.set(items).is_ok() {
        host.feed.send("plugin.updated", &json!({}));
    }
}

pub async fn list(
    axum::extract::State(host): axum::extract::State<super::Shared>,
    axum::extract::Query(scope): axum::extract::Query<super::terminal::Scope>,
) -> super::Reply {
    let host = scope.select(&host).await?;
    let items = host.plugins.get().map(Vec::as_slice).unwrap_or_default();
    Ok(axum::Json(json!({"location":host.location(),"data":items})))
}

/// What else a client asks for only matters for a plugin that is found.
#[derive(serde::Deserialize)]
pub struct Drawn {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    id: String,
}

/// Extensions of this service draw nothing in clients.
pub async fn gui(
    axum::extract::State(host): axum::extract::State<super::Shared>,
    axum::extract::Query(wanted): axum::extract::Query<Drawn>,
) -> super::Reply {
    host.at(wanted.directory.as_deref()).await?;
    let text = format!(
        "No active plugin with a ./gui-experimental manifest: {}",
        wanted.id
    );
    let mut missing = super::failure(StatusCode::NOT_FOUND, "PluginNotFoundError", &text);
    missing.1["pluginID"] = json!(wanted.id);
    Err(missing)
}

fn unlisted(names: &str, field: &str) -> super::Failure {
    let subject = match field {
        "target" => "Plugin package is",
        _ => "Plugin packages are",
    };
    let text = format!("{subject} not in the current server inventory: {names}");
    let mut wrong = super::failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text);
    wrong.1["field"] = json!(field);
    wrong
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checked {
    target: Option<String>,
}

/// Extensions are files the launcher names. None comes from a registry that could have a newer one.
pub async fn check(
    state: axum::extract::State<super::Shared>,
    scope: axum::extract::Query<super::terminal::Scope>,
    axum::Json(wanted): axum::Json<Checked>,
) -> super::Reply {
    if let Some(target) = wanted.target {
        return Err(unlisted(&target, "target"));
    }
    list(state, scope).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outdated {
    targets: Vec<String>,
}

pub async fn update(
    axum::Json(wanted): axum::Json<Outdated>,
) -> std::result::Result<StatusCode, super::Failure> {
    if !wanted.targets.is_empty() {
        return Err(unlisted(&wanted.targets.join(", "), "targets"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Why a method was not called.
pub fn refused(kind: &str, text: &str) -> super::Failure {
    let mut wrong = super::failure(StatusCode::BAD_REQUEST, "RpcError", text);
    wrong.1["type"] = json!(kind);
    wrong
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    #[serde(default)]
    input: Value,
}

/// Methods of the service's own features. Extensions offer none to clients.
pub async fn call(
    axum::extract::State(host): axum::extract::State<super::Shared>,
    axum::extract::Path((rpc, method)): axum::extract::Path<(String, String)>,
    axum::extract::Query(scope): axum::extract::Query<super::terminal::Scope>,
    axum::Json(asked): axum::Json<Asked>,
) -> super::Reply {
    let host = scope.select(&host).await?;
    match rpc.as_str() {
        super::goals::RPC => super::goals::call(&host, &method, &asked.input).await,
        super::browser::RPC => super::browser::call(&host, &method, &asked.input).await,
        super::quota::CHATGPT | super::quota::CLAUDE => {
            super::quota::call(&host, &rpc, &method, asked.input).await
        }
        _ => {
            let text = format!("RPC is unavailable: {rpc}");
            Err(refused("rpc.unavailable", &text))
        }
    }
}
