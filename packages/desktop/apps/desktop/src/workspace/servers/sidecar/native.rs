//! An isolated desktop launch owns exactly one Rust server over private pipes.
use super::{ConnectedService, HttpBase, host, probe};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

static SERVICE: Mutex<Option<Service>> = Mutex::new(None);

pub(super) fn selected() -> bool {
    static SELECTED: OnceLock<bool> = OnceLock::new();
    *SELECTED.get_or_init(|| {
        option_env!("ARCCODE_NATIVE_ONLY") == Some("1")
            || std::env::var_os("ARCCODE_NATIVE_SERVER").is_some_and(|v| v == "1")
    })
}

pub(super) fn disable() {
    if let Err(error) = std::thread::Builder::new()
        .name("arccode-stop".into())
        .spawn(|| {
            let mut service = SERVICE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if host::local_server_disabled() {
                drop(service.take());
            }
        })
    {
        eprintln!("ArcCode server shutdown failed: {error}");
    }
}

pub(super) fn stop() {
    let mut service = SERVICE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    drop(service.take());
}

struct Service {
    child: Child,
    http: HttpBase,
}

impl Drop for Service {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        for _ in 0..600 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn connect(cancel: &AtomicBool) -> Result<ConnectedService, String> {
    let mut current = SERVICE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cancel.load(Ordering::Acquire) {
        return Err("Server startup cancelled".into());
    }
    if let Some(service) = current.as_mut()
        && service
            .child
            .try_wait()
            .map_err(|_| "Cannot check server")?
            .is_some()
    {
        drop(current.take());
    }
    if current.is_none() {
        let service = launch(false)?;
        if cancel.load(Ordering::Acquire) {
            return Err("Server startup cancelled".into());
        }
        *current = Some(service);
    }
    let service = current.as_ref().ok_or("Missing server")?;
    let version = env!("CARGO_PKG_VERSION").to_owned();
    Ok(ConnectedService {
        http: service.http.clone(),
        adopted: None,
        bundled_version: Some(version),
    })
}

fn launch(inspect: bool) -> Result<Service, String> {
    #[cfg(unix)]
    if !host::rooted() {
        return Err("Native mode requires an isolated desktop root".into());
    }
    if !cfg!(target_os = "macos") {
        return Err("Native server requires macOS".into());
    }
    let root = PathBuf::from(std::env::var_os("RUNE_DIRS_ROOT").ok_or("Missing desktop root")?);
    if !root.is_absolute() || !root.is_dir() {
        return Err("Invalid desktop root".into());
    }
    let profile = root.join("native.json");
    if profile.is_symlink() || !profile.is_file() {
        return Err("Invalid native profile".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(profile)
        .and_then(|file| file.take(16384).read_to_end(&mut bytes))
        .map_err(|_| "Cannot read native profile")?;
    if bytes.len() >= 16384 {
        return Err("Native profile too large".into());
    }
    let mut launch: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid native profile")?;
    if !launch["interactive"].is_object()
        || launch.as_object().is_none_or(|fields| {
            let known = ["interactive", "localModels", "catalog"];
            fields.keys().any(|name| !known.contains(&name.as_str()))
        })
    {
        return Err("Expected interactive, localModels and catalog only".into());
    }
    if launch["localModels"]
        .as_array()
        .is_some_and(|models| models.iter().any(|model| !model["remote"]["apiKey"].is_null()))
    {
        return Err("Provider keys are not accepted in the native profile".into());
    }
    let storage = host::data_dir()
        .ok_or("Missing desktop storage")?
        .join("native");
    std::fs::create_dir_all(&storage).map_err(|_| "Cannot create native storage")?;
    let storage = storage
        .canonicalize()
        .map_err(|_| "Invalid native storage")?;
    if !storage.starts_with(root.canonicalize().map_err(|_| "Invalid desktop root")?) {
        return Err("Native storage outside desktop root".into());
    }
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|_| "Cannot initialize local authentication")?;
    let password = URL_SAFE_NO_PAD.encode(nonce);
    launch["password"] = Value::String(password.clone());
    launch["database"] = Value::from(
        storage
            .join("interactive.sqlite")
            .to_str()
            .ok_or("Invalid database path")?,
    );
    launch["dataDir"] = Value::from(storage.to_str().ok_or("Invalid storage path")?);
    let packet = serde_json::to_vec(&launch).map_err(|_| "Cannot encode native profile")?;
    if packet.len() >= 16384 {
        return Err("Native launch too large".into());
    }

    let executable = std::env::current_exe()
        .map_err(|_| "Missing desktop executable")?
        .with_file_name("arccode-server");
    let mut command = Command::new(executable);
    if inspect {
        command.arg("--inspect");
    }
    command.env_clear().env("PATH", "").current_dir(storage);
    for name in ["HOME", "USER", "TMPDIR", "CODEX_HOME", "LANG"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "Cannot start native server")?;
    let mut service = Service {
        child,
        http: HttpBase::new(String::new()),
    };
    let input = service.child.stdin.as_mut().ok_or("Missing server pipe")?;
    input
        .write_all(&packet)
        .and_then(|()| input.write_all(b"\n"))
        .map_err(|_| "Cannot configure native server")?;
    let output = service.child.stdout.take().ok_or("Missing server output")?;
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("arccode-ready".into())
        .spawn(move || {
            let mut line = String::new();
            if BufReader::new(output)
                .take(4096)
                .read_line(&mut line)
                .is_ok()
                && line.ends_with('\n')
            {
                let _ = sender.send(line);
            }
        })
        .map_err(|_| "Cannot observe server startup")?;
    let line = receiver
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "Native server did not start")?;
    let ready: Value = serde_json::from_str(&line).map_err(|_| "Invalid server response")?;
    let port = ready["url"]
        .as_str()
        .and_then(|url| url.strip_prefix("http://127.0.0.1:"))
        .and_then(|port| port.parse::<std::num::NonZeroU16>().ok())
        .ok_or("Invalid native endpoint")?;
    if ready["readOnly"] != false {
        return Err("Expected interactive server".into());
    }
    let url = format!("http://127.0.0.1:{port}");
    let info = probe::Info {
        id: None,
        version: Some(env!("CARGO_PKG_VERSION").into()),
        pid: service.child.id(),
        url: url.clone(),
        password: Some(password.clone()),
    };
    let mut agent = probe::ProbeAgent::new(Duration::from_secs(3));
    if !matches!(probe::probe_result(&info, &mut agent), probe::ProbeOutcome::Service(found) if found.compatible && found.state == probe::ServiceState::Ready)
    {
        return Err("Native server identity or version mismatch".into());
    }
    service.http = HttpBase::new(url).with_password(password);
    Ok(service)
}

/// Diagnose an isolated launch through the desktop's real transport before opening a window.
pub(crate) fn print_status() {
    let report = if selected() {
        launch(true).and_then(|connected| {
            let client = super::server_from_http(&connected.http);
            opencode_kit::async_task::block_on_fast(async {
                let mut counts = serde_json::Map::new();
                for resource in ["provider", "config", "model", "agent", "project"] {
                    let response = client
                        .get(&format!("/api/{resource}"))
                        .await
                        .map_err(|_| format!("Cannot read {resource}"))?;
                    let entries = response
                        .get("data")
                        .unwrap_or(&response)
                        .as_array()
                        .ok_or_else(|| format!("Invalid {resource} catalog"))?;
                    counts.insert(resource.to_owned(), Value::from(entries.len()));
                }
                Ok(Value::Object(counts))
            })
        })
    } else {
        Err("Select the isolated Rust backend first".into())
    };
    match report {
        Ok(counts) => println!("{counts}"),
        Err(message) => {
            eprintln!("ArcCode: {message}");
            std::process::exit(1);
        }
    }
}
