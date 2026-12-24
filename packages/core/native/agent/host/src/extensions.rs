use arccode_agent_runtime::extension::Worker;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

type Result<T> = std::result::Result<T, &'static str>;

pub struct Tools {
    workers: Vec<Worker>,
    routes: BTreeMap<String, usize>,
    pub definitions: Vec<Value>,
}
async fn exchange(worker: &Worker, packet: Value) -> Result<Value> {
    let reply = worker.request(&packet.to_string()).await?;
    serde_json::from_str(&reply).map_err(|_| "Invalid response")
}
impl Tools {
    pub async fn load(sources: &[String]) -> Result<Self> {
        let mut tools = Self {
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
        let mut ids = std::collections::HashSet::new();
        for source in sources {
            let worker = Worker::spawn(&exe)?;
            let info = exchange(&worker, json!({"op":"open","source":source})).await?;
            let key = info["id"].as_str().ok_or("Missing identity")?.to_owned();
            if !ids.insert(key) {
                return Err("Duplicate extension");
            }
            let registered = exchange(&worker, json!({"op":"setup","options":{}})).await?;
            for tool in registered["tools"].as_array().ok_or("Missing tools")? {
                let name = tool["name"].as_str().ok_or("Invalid tool")?;
                if tools
                    .routes
                    .insert(name.into(), tools.workers.len())
                    .is_some()
                {
                    return Err("Duplicate tool");
                }
                tools.definitions.push(json!({"type":"function","function":{"name":name,"description":tool["description"],"parameters":tool["input"]}}));
            }
            tools.workers.push(worker);
        }
        Ok(tools)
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

pub fn sources(files: &[PathBuf]) -> Result<Vec<String>> {
    if files.len() > 8 {
        return Err("Too many extensions");
    }
    files
        .iter()
        .map(|file| {
            let name = file.to_str().ok_or("Invalid extension")?;
            if !file.is_absolute()
                || !(name.ends_with(".arc.js") || name.ends_with(".arc.mjs"))
                || file.is_symlink()
                || !file.is_file()
                || file.metadata().map_err(|_| "Missing extension")?.len() > 1024 * 1024
            {
                return Err("Invalid extension");
            }
            std::fs::read_to_string(file).map_err(|_| "Missing extension")
        })
        .collect()
}
