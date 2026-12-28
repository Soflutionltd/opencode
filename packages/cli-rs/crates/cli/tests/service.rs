//! Runs service and pairing commands with an isolated home, channel and fake server binary.
#![cfg(unix)]

#[path = "../../service/tests/fixture/built.rs"]
mod built;

use std::path::PathBuf;
use std::process::{Command, Output};

use opencode_service::ts_command::write_script;

fn fake() -> PathBuf {
    built::built("opencode-cli", "fake-server")
}

struct Sandbox {
    root: opencode_util::temp::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let sandbox = Self { root: opencode_util::temp::tempdir().unwrap() };
        for dir in ["home", "state/opencode", "config/opencode", "data", "cache", "work"] {
            std::fs::create_dir_all(sandbox.path(dir)).unwrap();
        }
        let script = format!(
            r#"#!/bin/sh
echo "$*" >> '{log}'
case "$*" in
  "serve --service") exec '{service}' '{registration}' '{log}' ;;
  "service set remote true")
    mkdir -p '{data}/opentunnel/default'
    printf '{{"hostname":"t1.tunnel.test","id":"t","certificateExpiry":"2099-01-01T00:00:00.000Z"}}' > '{data}/opentunnel/default/tunnel.json'
    for name in token private-key.pem certificate.pem; do printf x > "{data}/opentunnel/default/$name"; done
    : > '{data}/opentunnel/default/chain.pem'
    config='{config}'
    if [ -f "$config" ]; then body=$(sed 's/}}$//' "$config" | tr -d '\n'); else body='{{'; fi
    case "$body" in "{{") sep="" ;; *) sep="," ;; esac
    printf '%s%s"remote":{{"route":"r0ute"}}}}\n' "$body" "$sep" > "$config"
    ;;
  *) exit 9 ;;
esac
"#,
            log = sandbox.path("log").display(),
            service = fake().display(),
            registration = sandbox.path("state/opencode/service-local.json").display(),
            data = sandbox.path("data").display(),
            config = sandbox.path("config/opencode/service-local.json").display(),
        );
        write_script(&sandbox.path("opencode-ts"), &script);
        sandbox
    }

    fn path(&self, part: &str) -> PathBuf {
        self.root.path().join(part)
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-native"));
        command
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.path("home"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("OPENCODE_CONFIG_DIR", self.path("config/opencode"))
            .env("OPENCODE_CHANNEL", "local")
            .env("OPENCODE_CLI_NAME", "opencode")
            .env("OPENCODE_TS_BIN", self.path("opencode-ts"))
            .current_dir(self.path("work"));
        for (name, value) in env {
            command.env(name, value);
        }
        command.output().unwrap_or_else(|error| panic!("opencode-native {args:?}: {error}"))
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.path("log")).unwrap_or_default()
    }

    fn registration(&self) -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(self.path("state/opencode/service-local.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn config(&self) -> serde_json::Value {
        let text =
            std::fs::read_to_string(self.path("config/opencode/service-local.json")).unwrap_or_else(|_| "{}".into());
        serde_json::from_str(&text).unwrap()
    }

    // Lines of the request log from the service with this pid.
    fn requests(&self, pid: u64) -> Vec<String> {
        let prefix = format!("{pid} ");
        self.log()
            .lines()
            .filter_map(|line| line.strip_prefix(&prefix).map(str::to_owned))
            .filter(|line| line != "GET /api/info")
            .collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let needle = self.root.path().to_string_lossy().into_owned();
        // `ps` and not `/proc`, which macOS lacks.
        let listed = Command::new("ps").args(["-axww", "-o", "pid=,command="]).output().unwrap();
        for line in String::from_utf8_lossy(&listed.stdout).lines().filter(|line| line.contains(&needle)) {
            let pid = line.split_whitespace().next().and_then(|pid| pid.parse().ok());
            if let Some(pid) = pid.and_then(rustix::process::Pid::from_raw) {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            }
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn pid(registration: &serde_json::Value) -> u64 {
    registration["pid"].as_u64().unwrap()
}

#[test]
fn start_status_stop_and_restart() {
    let sandbox = Sandbox::new();
    let status = sandbox.run(&["service", "status"], &[]);
    assert_eq!(text(&status.stdout), "stopped\n");

    let start = sandbox.run(&["service", "start"], &[]);
    assert!(start.status.success(), "{}", text(&start.stderr));
    let first = sandbox.registration().unwrap();
    assert_eq!(text(&start.stdout), format!("{}\n", first["url"].as_str().unwrap()));
    // A second start reuses the running service.
    let again = sandbox.run(&["service", "start"], &[]);
    assert_eq!(again.stdout, start.stdout);
    assert_eq!(sandbox.log().matches("serve --service").count(), 1);
    assert_eq!(text(&sandbox.run(&["service", "status"], &[]).stdout), text(&start.stdout));

    // Restart: SIGTERM, then a new service. No explicit terminal shutdown: the daemon stops with its owner.
    let restart = sandbox.run(&["service", "restart"], &[]);
    assert!(restart.status.success(), "{}", text(&restart.stderr));
    let second = sandbox.registration().unwrap();
    assert_ne!(pid(&second), pid(&first));
    assert_eq!(text(&restart.stdout), format!("{}\n", second["url"].as_str().unwrap()));
    assert_eq!(sandbox.requests(pid(&first)), ["SIGTERM"]);

    let stop = sandbox.run(&["service", "stop"], &[]);
    assert!(stop.status.success(), "{}", text(&stop.stderr));
    assert_eq!(text(&stop.stdout), "");
    assert!(sandbox.registration().is_none());
    assert_eq!(sandbox.requests(pid(&second)), ["SIGTERM"]);
    assert_eq!(text(&sandbox.run(&["service", "status"], &[]).stdout), "stopped\n");
}

#[test]
fn invalid_service_config_is_not_overwritten_while_status_and_stop_still_work() {
    let sandbox = Sandbox::new();
    let start = sandbox.run(&["service", "start"], &[]);
    assert!(start.status.success(), "{}", text(&start.stderr));
    let url = text(&start.stdout);
    let registration_before = std::fs::read_to_string(sandbox.path("state/opencode/service-local.json")).unwrap();

    let file = sandbox.path("config/opencode/service-local.json");
    let raw = "{\"hostname\":\"127.0.0.1\",\"port\":\"4096\",\"password\":\"keep-me\",\"env\":{\"KEEP\":\"1\"}}\n";
    std::fs::write(&file, raw).unwrap();

    for args in [
        &["service", "get"][..],
        &["service", "get", "password"][..],
        &["service", "set", "port", "4097"][..],
        &["service", "set", "remote", "true"][..],
        &["service", "unset", "port"][..],
        &["service", "start"][..],
        &["service", "restart"][..],
    ] {
        let output = sandbox.run(args, &[]);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let stderr = text(&output.stderr);
        assert!(
            stderr.contains(&format!("ServiceConfig.InvalidError: Invalid service config at {}", file.display())),
            "{args:?}: {stderr}"
        );
        assert!(stderr.contains(r#"["port"]"#), "{args:?}: {stderr}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), raw, "{args:?}");
        assert_eq!(
            std::fs::read_to_string(sandbox.path("state/opencode/service-local.json")).unwrap(),
            registration_before,
            "{args:?}"
        );
    }

    let status = sandbox.run(&["service", "status"], &[]);
    assert!(status.status.success(), "{}", text(&status.stderr));
    assert_eq!(text(&status.stdout), url);

    let stop = sandbox.run(&["service", "stop"], &[]);
    assert!(stop.status.success(), "{}", text(&stop.stderr));
    assert!(sandbox.registration().is_none());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), raw);
}

#[test]
fn set_stops_the_service_without_ending_terminals() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run(&["service", "start"], &[]).status.success());
    let first = sandbox.registration().unwrap();
    // `set disabled false` does not stop the service.
    assert!(sandbox.run(&["service", "set", "disabled", "false"], &[]).status.success());
    assert!(sandbox.registration().is_some());
    let set = sandbox.run(&["service", "set", "port", "5000"], &[]);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert!(sandbox.registration().is_none());
    assert_eq!(sandbox.requests(pid(&first)), ["SIGTERM"]);
    assert_eq!(sandbox.config(), serde_json::json!({ "disabled": false, "port": 5000 }));
}

#[test]
fn set_remote_true_runs_the_typescript_command() {
    let sandbox = Sandbox::new();
    let set = sandbox.run(&["service", "set", "remote", "true"], &[]);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert_eq!(sandbox.log(), "service set remote true\n");
    assert_eq!(text(&sandbox.run(&["service", "get", "remote"], &[]).stdout), "true\n");
    // A failure of the TS command is the exit code.
    write_script(&sandbox.path("opencode-ts"), "#!/bin/sh\necho tunnel failed >&2\nexit 4\n");
    let failed = sandbox.run(&["service", "set", "remote", "true"], &[]);
    assert_eq!(failed.status.code(), Some(4));
    assert_eq!(text(&failed.stderr), "tunnel failed\n");
}

#[test]
fn pair_remote_enables_remote_access_and_waits_for_the_tunnel() {
    let sandbox = Sandbox::new();
    let pair = sandbox.run(&["pair", "--remote", "--yes"], &[("FAKE_URLS", "https://r0ute.t1.tunnel.test")]);
    assert!(pair.status.success(), "{}", text(&pair.stderr));
    let stdout = text(&pair.stdout);
    // `--yes` still shows the warning, then the tunnel link with its QR code.
    assert!(stdout.contains("This will expose your OpenCode server to the internet."), "{stdout}");
    assert!(stdout.contains("expire in 5 minutes."), "{stdout}");
    assert!(stdout.contains("  https://r0ute.t1.tunnel.test/auth/connect/CODE7\n\n  ██"), "{stdout}");
    assert!(!stdout.contains("127.0.0.1"), "{stdout}");
    assert_eq!(text(&pair.stderr), "");
    assert_eq!(
        // The fake binary's arguments; the service's request lines start with its pid.
        sandbox.log().lines().filter(|line| !line.starts_with(|c: char| c.is_ascii_digit())).collect::<Vec<_>>(),
        ["service set remote true", "serve --service"]
    );
    assert_eq!(sandbox.config(), serde_json::json!({ "remoteAccepted": true, "remote": { "route": "r0ute" } }));
    // Accepted once: a second pair does not ask, and remote access is already on.
    let again = sandbox.run(&["pair", "--remote"], &[("FAKE_URLS", "https://r0ute.t1.tunnel.test")]);
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert!(!text(&again.stdout).contains("This will expose"));
    assert_eq!(sandbox.log().matches("service set remote true").count(), 1);
}

#[test]
fn pair_prints_links_and_the_ssh_hint() {
    let sandbox = Sandbox::new();
    let pair = sandbox.run(&["pair"], &[]);
    assert!(pair.status.success(), "{}", text(&pair.stderr));
    let url = sandbox.registration().unwrap()["url"].as_str().unwrap().to_owned();
    let port = url.rsplit(':').next().unwrap();
    assert_eq!(
        text(&pair.stdout),
        format!(
            "\n  Open a link to connect. Links work once and expire in 5 minutes.\n\n  {url}/auth/connect/CODE7\n\n"
        )
    );
    assert!(
        text(&pair.stderr).contains(&format!("  ssh -L {port}:127.0.0.1:{port} <host>\n")),
        "{}",
        text(&pair.stderr)
    );
    let pid = pid(&sandbox.registration().unwrap());
    assert_eq!(sandbox.requests(pid), ["POST /api/pair"]);
}
