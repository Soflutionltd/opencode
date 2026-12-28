//! What is asked over HTTP: which simulator a project uses, starting it, letting it go.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};

/// A simulator the project could use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    /// "iOS 26.5"
    pub system: String,
    pub on: bool,
    /// The appearance of its screen, once it runs.
    pub dark: bool,
}

/// The installed program, on a Mac whose Xcode can run simulators. Looked for once.
pub fn found() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND.get_or_init(look).as_deref()
}

fn look() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let home = std::env::home_dir()?;
    let places = [
        home.join(".local/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
    ];
    let program = places
        .into_iter()
        .map(|place| place.join("phonesimulator"))
        .find(|file| file.is_file())?;
    // The command line tools alone have no simulator.
    let xcode = Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let xcode = PathBuf::from(String::from_utf8(xcode.stdout).ok()?.trim());
    xcode
        .join("Platforms/iPhoneSimulator.platform")
        .is_dir()
        .then_some(program)
}

pub(crate) struct Daemon {
    http: ureq::Agent,
    pub(crate) host: String,
    pub(crate) scope: String,
    token: String,
}

pub(crate) struct Status {
    pub(crate) chosen: Option<String>,
    pub(crate) device: Option<Device>,
}

pub(crate) struct Device {
    pub(crate) phone: Phone,
    pub(crate) why: Option<String>,
}

/// Simulators are the only devices named so; a Mac app, a phone or an Android device is not shown.
pub(crate) fn simulator(id: &str) -> bool {
    id.len() == 36
        && id.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && id.bytes().all(|c| c == b'-' || c.is_ascii_hexdigit())
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// `None` for anything but a simulator.
pub(crate) fn device(own: &Value) -> Option<Device> {
    let id = own["udid"].as_str().filter(|id| simulator(id))?;
    let state = own["state"].as_str().unwrap_or_default();
    let phone = Phone {
        id: id.to_owned(),
        name: text(&own["name"]),
        system: text(&own["runtime"]),
        on: !matches!(state, "stopped" | "failed"),
        dark: own["appearance"] == "dark",
    };
    Some(Device {
        phone,
        why: own["reason"].as_str().map(str::to_owned),
    })
}

impl Daemon {
    /// Signs in as the viewer of the project in `folder`. The code works once and is never written down.
    pub(crate) fn enter(program: &Path, folder: &Path) -> Result<Self, String> {
        let said = Command::new(program)
            .args(["open", "--print"])
            .current_dir(folder)
            .stdin(Stdio::null())
            .output();
        let said = said.map_err(|why| why.to_string())?;
        let link = String::from_utf8_lossy(&said.stdout);
        let parts = link.trim().rsplit('\n').next().and_then(|line| {
            let (host, rest) = line.strip_prefix("http://")?.split_once("/viewer/")?;
            let (scope, code) = rest.split_once("#code=")?;
            Some((
                host.to_owned(),
                scope.split('?').next().unwrap_or(scope).to_owned(),
                code.to_owned(),
            ))
        });
        let Some((host, scope, code)) = parts else {
            let why = String::from_utf8_lossy(&said.stderr).trim().to_owned();
            return Err(if why.is_empty() {
                "PhoneSimulator did not answer".into()
            } else {
                why
            });
        };
        // Nothing but this Mac is ever talked to.
        if !host.starts_with("127.0.0.1:") && !host.starts_with("localhost:") {
            return Err("PhoneSimulator is not on this Mac".into());
        }
        let config = net_trust::agent_config_for("http://")
            .http_status_as_error(false)
            .proxy(None)
            .max_redirects(0);
        let http = config.timeout_connect(Some(Duration::from_secs(5))).build();
        let mut own = Self {
            http: net_trust::build_agent(http),
            host,
            scope,
            token: String::new(),
        };
        let got = own.ask(
            "POST",
            "/api/v1/auth/exchange",
            Some(json!({ "code": code })),
            15,
        )?;
        own.token = text(&got["token"]);
        Ok(own)
    }

    fn ask(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        seconds: u64,
    ) -> Result<Value, String> {
        let link = format!("http://{}{path}", self.host);
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(link)
            .header("content-type", "application/json");
        // Its screen opens to its own pages only, whose place this takes.
        let request = request.header("origin", format!("http://{}", self.host));
        let request = if self.token.is_empty() {
            request
        } else {
            request.header("authorization", format!("Bearer {}", self.token))
        };
        let request = request
            .body(body.map(|body| body.to_string()).unwrap_or_default())
            .map_err(|why| why.to_string())?;
        let request = self
            .http
            .configure_request(request)
            .timeout_global(Some(Duration::from_secs(seconds)))
            .build();
        let mut answer = self.http.run(request).map_err(|why| why.to_string())?;
        let status = answer.status();
        let body = answer
            .body_mut()
            .read_to_string()
            .map_err(|why| why.to_string())?;
        let mut body: Value = serde_json::from_str(&body).unwrap_or_default();
        if status.is_success() {
            return Ok(body["data"].take());
        }
        Err(body["detail"].as_str().map_or_else(
            || format!("PhoneSimulator answered {status}"),
            str::to_owned,
        ))
    }

    fn path(&self, id: Option<&str>) -> String {
        let which = id.map(|id| format!("?udid={id}")).unwrap_or_default();
        format!("/api/v1/scopes/{}{which}", self.scope)
    }

    pub(crate) fn status(&self, id: Option<&str>) -> Result<Status, String> {
        let got = self.ask("GET", &self.path(id), None, 15)?;
        if got["enabled"] == false {
            return Err(got["reason"]
                .as_str()
                .unwrap_or("The simulator is off for this project")
                .to_owned());
        }
        Ok(Status {
            chosen: got["default_udid"].as_str().map(str::to_owned),
            device: device(&got["device"]),
        })
    }

    /// Starts the simulator when it is off. The ticket opens its screen once.
    pub(crate) fn start(&self, id: &str) -> Result<(String, Option<Device>), String> {
        let got = self.ask("POST", &self.path(Some(id)), Some(json!({})), 240)?;
        Ok((text(&got["ticket"]), device(&got["device"])))
    }

    pub(crate) fn choose(&self, id: &str) -> Result<(), String> {
        let path = format!("/api/v1/scopes/{}/device", self.scope);
        self.ask("PUT", &path, Some(json!({ "udid": id })), 60)
            .map(drop)
    }

    pub(crate) fn turn_off(&self, id: &str) -> Result<(), String> {
        let path = format!("{}&shutdown=true", self.path(Some(id)));
        self.ask("DELETE", &path, None, 60).map(drop)
    }

    /// Those running first, then by name.
    pub(crate) fn phones(&self) -> Result<Vec<Phone>, String> {
        let path = format!("/api/v1/scopes/{}/devices", self.scope);
        let got = self.ask("GET", &path, None, 30)?;
        let all = got["devices"].as_array().into_iter().flatten();
        let usable =
            all.filter(|own| own["usable"] != false && own["udid"].as_str().is_some_and(simulator));
        // Those PhoneSimulator copies to make others.
        let usable = usable.filter(|own| {
            own["name"]
                .as_str()
                .is_none_or(|name| !name.contains("· template ·"))
        });
        let mut phones = usable
            .map(|own| Phone {
                id: text(&own["udid"]),
                name: text(&own["name"]),
                system: text(&own["runtime"]),
                on: own["state"] == "Booted",
                dark: false,
            })
            .collect::<Vec<_>>();
        phones.sort_by(|a, b| b.on.cmp(&a.on).then_with(|| a.name.cmp(&b.name)));
        Ok(phones)
    }
}

/// The simulator an agent uses for the project in `folder`, when one runs. Starts nothing.
pub fn showing(folder: &Path) -> Option<Phone> {
    let daemon = Daemon::enter(found()?, folder).ok()?;
    let device = daemon.status(None).ok()?.device?;
    device.phone.on.then_some(device.phone)
}
