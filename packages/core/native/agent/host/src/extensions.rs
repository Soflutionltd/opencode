use arccode_agent_runtime::extension::Worker;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

type Result<T> = std::result::Result<T, &'static str>;

pub struct Source {
    path: PathBuf,
    text: String,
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
        let worker = Worker::spawn(exe)?;
        let info = exchange(
            &worker,
            json!({"op":"open","source":source.text,"legacy_id":source.legacy_id}),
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
            if self.routes.contains_key(name) || entries.insert(name, tool).is_some() {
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
    pub fn has_active(&self) -> bool {
        !self.workers.is_empty()
    }
    pub async fn call(&self, name: &str, input: &Value) -> Result<String> {
        let index = *self.routes.get(name).ok_or("Unknown tool")?;
        let reply = exchange(
            &self.workers[index],
            json!({"op":"call","name":name,"input":input}),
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

pub fn sources(files: &[PathBuf]) -> Result<Vec<Source>> {
    if files.len() > 8 {
        return Err("Too many extensions");
    }
    files
        .iter()
        .map(|file| {
            let name = file.to_str().ok_or("Invalid extension")?;
            if !file.is_absolute()
                || !(name.ends_with(".js") || name.ends_with(".mjs"))
                || file.is_symlink()
                || !file.is_file()
                || file.metadata().map_err(|_| "Missing extension")?.len() > 1024 * 1024
            {
                return Err("Invalid extension");
            }
            let text = std::fs::read_to_string(file).map_err(|_| "Missing extension")?;
            let legacy_id = file
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or("Invalid identity")?
                .to_owned();
            Ok(Source {
                path: file.clone(),
                text,
                legacy_id,
            })
        })
        .collect()
}

// Probe a fresh generation in the background. HTTP handlers only see settled snapshots.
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
    scope.check(&host)?;
    let items = host.plugins.get().map(Vec::as_slice).unwrap_or_default();
    Ok(axum::Json(
        json!({"location":{"directory":host.feed.directory},"data":items}),
    ))
}
