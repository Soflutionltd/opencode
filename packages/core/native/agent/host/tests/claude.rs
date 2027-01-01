//! Claude subscriptions, with a small stand-in for the Claude Code program.
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";

/// Runs with the system shell, so the tests need nothing installed. It notes how it was started and
/// what it is told, and does what the last words of a prompt say.
const PROGRAM: &str = r##"#!/bin/sh
cd "$CLAUDE_CONFIG_DIR" || exit 1
printf 'START %s\n' "$*" >> heard
for own in "$@"; do case "$own" in
  --session-id=*) sid=${own#*=};;
  --resume=*) from=${own#*=}; [ -n "$sid" ] || sid=$from;;
esac; done
if [ -n "$from" ] && [ ! -f "$from" ]; then echo "No conversation found with session ID: $from" >&2; exit 1; fi
say() { printf '%s\n' "$1"; }
turn=0
talk() {
  turn=$((turn + 1)); touch "$sid"
  say "{\"type\":\"stream_event\",\"parent_tool_use_id\":null,\"event\":{\"type\":\"message_start\",\"message\":{\"id\":\"m$$-$turn\",\"model\":\"m\",\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":3,\"cache_creation_input_tokens\":2,\"output_tokens\":1}}}}"
  say '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
  say "{\"type\":\"stream_event\",\"parent_tool_use_id\":null,\"event\":{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"$1\"}}}"
}
whole() { say "{\"type\":\"assistant\",\"uuid\":\"a$$-$turn$2\",\"session_id\":\"$sid\",\"parent_tool_use_id\":null,\"message\":{\"id\":\"m$$-$turn\",\"content\":[$1],\"usage\":{\"output_tokens\":7}}}"; }
over() { say '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_stop"}}'; }
result() { say "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":2,\"stop_reason\":\"end_turn\",\"result\":\"\"}"; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> heard
  id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  ok() { say "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$id\",\"response\":$1}}"; }
  case "$line" in
    *'"subtype":"initialize"'*) if mkdir miss-once/used 2>/dev/null; then
        ok '{"claude_code_version":"2.1.356","account":{"tokenSource":"none"}}'
        continue
      fi;;
  esac
  case "$line" in
    *'"subtype":"initialize"'*) ok "{\"claude_code_version\":\"2.1.356\",\"account\":$(cat account),\"models\":[{\"value\":\"default\"},{\"value\":\"opus\",\"displayName\":\"Opus 5\",\"resolvedModel\":\"claude-opus-5\",\"supportedEffortLevels\":[\"low\",\"high\"]},{\"value\":\"haiku\",\"displayName\":\"Haiku\",\"resolvedModel\":\"claude-haiku-5\"}]}";;
    *'"subtype":"get_usage"'*) ok "$(cat limits)";;
    *'"subtype":"get_context_usage"'*) ok '{"rawMaxTokens":500000}';;
    *'"subtype":"interrupt"'*) ok '{}'; [ -n "$slow" ] && { slow=; say '{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["stopped"]}'; };;
    *'"type":"control_request"'*) ok '{}';;
    *'"type":"control_response"'*) if [ -n "$calling" ]; then
        calling=; say "{\"type\":\"user\",\"uuid\":\"r$$-$turn\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t1\"}]}}"
        talk "it said so"; whole '{"type":"text","text":"it said so"}'; over; result; fi;;
    *'"type":"user"'*)
      say '{"type":"system","subtype":"init","mcp_servers":[{"name":"opencode","status":"connected"}]}'
      case "$line" in
        *'"text":"slow"'*) slow=1; talk "beg";;
        *'"text":"limit"'*) say "{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"rejected\",\"resetsAt\":4102444800,\"rateLimitType\":\"five_hour\"}}"
          say '{"type":"assistant","uuid":"e","parent_tool_use_id":null,"error":"rate_limit","message":{"id":"e","content":[]}}'
          say '{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":""}';;
        *'"text":"unreached"'*|*'summarize the conversation above'*)
          say '{"type":"assistant","uuid":"e","parent_tool_use_id":null,"error":"server_error","message":{"id":"e","content":[]}}'
          say '{"type":"result","subtype":"success","is_error":true,"result":"API Error: Connection refused (ECONNREFUSED)"}'; lost=$line;;
        *'connection to the model was lost'*) case "$lost" in
          *'summarize the conversation above'*) text='## Objective\n- Summed up';; *) text='back again';; esac
          talk "$text"; whole "{\"type\":\"text\",\"text\":\"$text\"}"; over; result;;
        *'"text":"tool"'*) talk "looking"; whole '{"type":"text","text":"looking"}'
          whole '{"type":"tool_use","id":"t1","name":"mcp__opencode__read","input":{"path":"a.txt"}}' b; over; calling=1
          say '{"type":"control_request","request_id":"c1","request":{"subtype":"mcp_message","server_name":"opencode","message":{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"read","arguments":{"path":"a.txt"},"_meta":{"claudecode/toolUseId":"t1"}}}}}';;
        *'"text":"plan"'*) text='Shall I go on?\n\n<next_message>Yes, go on with the parser.</next_message>'
          talk "$text"; whole "{\"type\":\"text\",\"text\":\"$text\"}"; over; result;;
        *) talk "fine"; whole '{"type":"text","text":"fine"}'; over; result;;
      esac;;
  esac
done
"##;

struct Server {
    process: Child,
    base: String,
    http: reqwest::Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        for _ in 0..300 {
            if self.process.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct Fixture {
    home: PathBuf,
    config: Value,
    _dirs: [tempfile::TempDir; 3],
}

impl Fixture {
    fn new() -> Self {
        let dirs = [0; 3].map(|_| tempfile::tempdir().unwrap());
        let path = |index: usize| dirs[index].path().canonicalize().unwrap();
        let (home, project, own) = (path(0), path(1), path(2));
        let program = own.join("program");
        fs::write(&program, PROGRAM).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(own.join("account"), r#"{"tokenSource":"none"}"#).unwrap();
        fs::write(own.join("heard"), "").unwrap();
        fs::write(project.join("a.txt"), "hello file\n").unwrap();
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
            "claude":{"executable":program,"env":{"CLAUDE_CONFIG_DIR":own}},
            "interactive":{"directory":project,"tools":true}});
        Self {
            home,
            config,
            _dirs: dirs,
        }
    }

    fn own(&self) -> &Path {
        Path::new(
            self.config["claude"]["env"]["CLAUDE_CONFIG_DIR"]
                .as_str()
                .unwrap(),
        )
    }

    /// The user signs in to the program.
    fn sign_in(&self) {
        let account = r#"{"tokenSource":"claude.ai","apiProvider":"firstParty"}"#;
        fs::write(self.own().join("account"), account).unwrap();
    }

    /// What the programs were told since the last time, without the setting up.
    fn heard(&self) -> Vec<String> {
        let file = self.own().join("heard");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(file, "").unwrap();
        text.lines().map(str::to_owned).collect()
    }

    fn open(&self) -> Server {
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", &self.home)
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(process.stdin.as_mut().unwrap(), "{}", self.config).unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        Server {
            process,
            base: format!("{}/api", ready["url"].as_str().unwrap()),
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
        }
    }

    /// One whose user is connected, with a conversation of this name.
    async fn connected(&self, sid: &str) -> Server {
        self.sign_in();
        let server = self.open();
        server.connect().await;
        server.models(2).await;
        let model = json!({"providerID":"claude-agent","id":"opus","variant":"high"});
        let session = json!({"id":sid,"title":"Mine","model":model});
        let (status, _) = server.send("POST", "session", session).await;
        assert_eq!(status, StatusCode::OK);
        self.heard();
        server
    }
}

impl Server {
    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let method = method.parse().unwrap();
        let request = self.http.request(method, format!("{}/{path}", self.base));
        let request = request.basic_auth("opencode", Some(PASSWORD)).json(&body);
        let reply = request.send().await.unwrap();
        (reply.status(), reply.json().await.unwrap_or_default())
    }

    async fn get(&self, path: &str) -> Value {
        let (status, mut body) = self.send("GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        body["data"].take()
    }

    async fn connect(&self) {
        let path = "integration/claude-agent/connect/external";
        let (status, _) = self
            .send("POST", path, json!({"methodID":"claude-login"}))
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    async fn models(&self, count: usize) -> Value {
        for _ in 0..500 {
            let models = self.get("model").await;
            if models.as_array().unwrap().len() == count {
                return models;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{}", self.get("integration/claude-agent").await);
    }

    async fn prompt(&self, sid: &str, text: &str) {
        let path = format!("session/{sid}/prompt");
        let (status, body) = self.send("POST", &path, json!({"text":text})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    async fn settle(&self, sid: &str) -> Vec<Value> {
        let path = format!("experimental/session/{sid}/wait");
        self.send("POST", &path, json!({})).await;
        let path = format!("session/{sid}/message?order=asc");
        let messages = self.get(&path).await;
        let messages = messages.as_array().unwrap().iter();
        messages.filter(|m| m["type"] != "idle").cloned().collect()
    }

    async fn ask(&self, sid: &str, text: &str) -> Value {
        self.prompt(sid, text).await;
        self.settle(sid).await.last().unwrap().clone()
    }
}

/// How often a program was started, and what the user said to it.
fn told(heard: &[String]) -> (Vec<&String>, Vec<String>) {
    let starts = heard.iter().filter(|line| line.starts_with("START "));
    let said = heard
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());
    let said = said.filter(|line| line["type"] == "user").map(|line| {
        let blocks = line["message"]["content"].as_array().unwrap().iter();
        let texts = blocks.filter_map(|block| block["text"].as_str());
        texts.collect::<Vec<_>>().join("|")
    });
    (starts.collect(), said.collect())
}

#[tokio::test]
async fn the_user_connects_the_account_of_the_program() {
    let fixture = Fixture::new();
    let server = fixture.open();
    let about = server.get("integration/claude-agent").await;
    assert_eq!(about["name"], "Anthropic");
    assert_eq!(about["methods"][0]["type"], "external");
    assert_eq!(server.get("model").await, json!([]));
    let path = "integration/claude-agent/connect/external";
    let (status, _) = server.send("POST", path, json!({"methodID":"other"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Nobody signed in to it yet, which the user is told with what to do.
    server.connect().await;
    let mut about = Value::Null;
    for _ in 0..500 {
        about = server.get("integration/claude-agent").await;
        if about["connections"][0]["status"].is_object() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let status = &about["connections"][0]["status"];
    assert_eq!(status["status"], "needs_auth");
    assert!(
        status["message"]
            .as_str()
            .unwrap()
            .contains("claude auth login")
    );

    fixture.sign_in();
    server.connect().await;
    let models = server.models(2).await;
    let restored = server.get("integration/claude-agent").await;
    assert_eq!(restored["connections"].as_array().unwrap().len(), 1);
    assert_eq!(
        restored["connections"][0]["id"],
        about["connections"][0]["id"]
    );
    assert_eq!(models[0]["name"], "Claude Opus 5");
    assert_eq!(models[0]["limit"]["context"], 432_000);
    assert_eq!(models[0]["family"], "claude-opus");
    assert_eq!(models[0]["variants"][1]["id"], "high");
    // How much is left is asked of the program, and kept until it is asked again.
    let limits = r#"{"subscription_type":"max","rate_limits":{"limits":[{"group":"weekly","percent":40,"resets_at":"2126-01-01T00:00:00Z","scope":null}]}}"#;
    fs::write(fixture.own().join("limits"), limits).unwrap();
    let told = server.get("experimental/limits").await;
    assert_eq!(told[0]["windows"], json!([]), "{told}");
    let told = server.get("experimental/limits?age=60").await;
    assert_eq!(
        (&told[0]["maker"], &told[0]["plan"]),
        (&json!("Anthropic"), &json!("max")),
        "{told}"
    );
    assert_eq!(
        (&told[0]["windows"][0]["id"], &told[0]["windows"][0]["used"]),
        (&json!("week"), &json!(40.0))
    );
    fs::write(fixture.own().join("limits"), limits.replace("40", "50")).unwrap();
    let again = server.get("experimental/limits?age=60&projects=true").await;
    assert_eq!(again[0]["windows"][0]["used"], 40.0);
    assert_eq!(again[0]["projects"], json!([]));
    fixture.heard();
    let model = json!({"providerID":"claude-agent","id":"opus","variant":"huge"});
    let (status, _) = server
        .send("POST", "session", json!({"id":"ses_a","model":model}))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // They are known at once the next time, without running it.
    drop(server);
    fixture.heard();
    let server = fixture.open();
    assert_eq!(server.models(2).await, models);
    assert!(fixture.heard().is_empty());
}

#[tokio::test]
async fn a_missing_login_at_startup_does_not_repeat_the_message() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    fs::create_dir(fixture.own().join("miss-once")).unwrap();
    let reply = server.ask("ses_a", "once").await;
    assert_eq!(reply["content"][0]["text"], "fine");
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert_eq!(starts.len(), 2);
    assert_eq!(said, ["once"]);
    let about = server.get("integration/claude-agent").await;
    assert!(about["connections"][0]["status"].is_null());
}

#[tokio::test]
async fn a_restored_login_clears_the_error_without_reconnecting_or_resending() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    fs::write(fixture.own().join("account"), r#"{"tokenSource":"none"}"#).unwrap();
    server.ask("ses_a", "private").await;
    let about = server.get("integration/claude-agent").await;
    assert_eq!(about["connections"][0]["status"]["status"], "needs_auth");
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert_eq!(starts.len(), 3);
    assert!(said.is_empty());
    fixture.sign_in();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let about = server.get("integration/claude-agent").await;
        if about["connections"][0]["status"].is_null() {
            assert!(told(&fixture.heard()).1.is_empty());
            return;
        }
    }
    panic!("login was not rechecked");
}

#[tokio::test]
async fn one_program_goes_on_with_a_conversation() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    let reply = server.ask("ses_a", "one").await;
    assert_eq!(reply["content"][0]["text"], "fine");
    assert_eq!(reply["tokens"]["input"], 10);
    assert_eq!(reply["tokens"]["cache"]["read"], 3);
    assert_eq!(reply["model"]["variant"], "high");
    server.ask("ses_a", "two").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert_eq!(starts.len(), 1);
    assert!(starts[0].contains("--model=opus") && starts[0].contains("--effort=high"));
    // It is only told what is new.
    assert_eq!(said, ["one", "two"]);

    // Its tools are those of this service, and it waits for their results.
    let reply = server.ask("ses_a", "tool").await;
    assert_eq!(reply["content"][0]["text"], "it said so");
    let heard = fixture.heard();
    assert!(told(&heard).0.is_empty());
    let answer = heard.iter().find(|line| line.contains("mcp_response"));
    assert!(answer.unwrap().contains("hello file"), "{heard:?}");

    // Another model does not need another program.
    let model = json!({"model":{"providerID":"claude-agent","id":"haiku"}});
    server.send("POST", "session/ses_a/model", model).await;
    server.ask("ses_a", "three").await;
    let heard = fixture.heard();
    assert!(told(&heard).0.is_empty());
    assert!(heard.iter().any(|line| line.contains("set_model")));

    // A service that starts again goes on where the program was.
    drop(server);
    let server = fixture.open();
    server.ask("ses_a", "four").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert!(starts.len() == 1 && starts[0].contains("--resume="));
    assert_eq!(said, ["four"]);

    // Without the program's own record it is told everything.
    drop(server);
    for file in fs::read_dir(fixture.own()).unwrap() {
        let file = file.unwrap().path();
        if file.file_name().unwrap().len() == 36 {
            fs::remove_file(file).unwrap();
        }
    }
    let server = fixture.open();
    server.ask("ses_a", "five").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert_eq!((starts.len(), said.len()), (2, 1));
    assert!(said[0].contains("<user>|one|</user>|<assistant>|fine"));
    assert!(said[0].ends_with("</conversation-checkpoint>|five"));

    let (status, _) = server.send("DELETE", "session/ses_a", Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    drop(server);
    let db = rusqlite::Connection::open(fixture.home.join("interactive.sqlite")).unwrap();
    let kept = "SELECT count(*) FROM kv WHERE key LIKE '%:sessions/%'";
    let kept: i64 = db.query_row(kept, [], |row| row.get(0)).unwrap();
    assert_eq!(kept, 0);
}

#[tokio::test]
async fn the_message_a_reply_expects_does_not_make_the_program_start_again() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    let reply = server.ask("ses_a", "plan").await;
    let text = json!([{"type":"text","text":"Shall I go on?"}]);
    assert_eq!(reply["content"], text);
    let next = server
        .get("experimental/session/ses_a/suggestion?locale=en")
        .await;
    assert_eq!(next, "Yes, go on with the parser.");
    fixture.heard();
    server.ask("ses_a", "two").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert!(starts.is_empty(), "{starts:?}");
    assert_eq!(said, ["two"]);

    // The record it keeps says the same.
    drop(server);
    let server = fixture.open();
    server.ask("ses_a", "three").await;
    let heard = fixture.heard();
    assert_eq!(told(&heard).1, ["three"]);
}

#[tokio::test]
async fn nothing_is_kept_of_a_passing_chat() {
    let mut fixture = Fixture::new();
    fixture.config["interactive"]["open"] = json!(true);
    let server = fixture.connected("ses_a").await;
    let path = "experimental/location/scratch?passing=true";
    let (_, place) = server.send("POST", path, json!({})).await;
    let model = json!({"providerID":"claude-agent","id":"opus"});
    let session = json!({"id":"ses_b","location":place,"model":model});
    let (status, made) = server.send("POST", "session", session).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    fixture.heard();
    server.ask("ses_b", "one").await;
    server.ask("ses_b", "two").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert!(starts.len() == 1 && starts[0].contains("--no-session-persistence"));
    assert_eq!(said, ["one", "two"]);

    // What another program cannot find, it is told.
    let messages = server.settle("ses_b").await;
    let back =
        json!({"messageID":messages.iter().rfind(|own| own["type"] == "user").unwrap()["id"]});
    let path = "session/ses_b/revert/stage";
    assert_eq!(server.send("POST", path, back).await.0, StatusCode::OK);
    server.ask("ses_b", "instead").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert!(starts.len() == 1 && !starts[0].contains("--resume"));
    assert!(
        said[0].contains("one") && said[0].ends_with("|instead"),
        "{said:?}"
    );
    drop(server);
    let db = rusqlite::Connection::open(fixture.home.join("interactive.sqlite")).unwrap();
    let kept = "SELECT count(*) FROM kv WHERE key LIKE '%ses_b%'";
    assert_eq!(db.query_row(kept, [], |row| row.get::<_, i64>(0)), Ok(0));
    let named = "SELECT title FROM session_v2 WHERE id='ses_b'";
    let named = db.query_row(named, [], |row| row.get::<_, String>(0));
    assert_eq!(named.as_deref(), Ok(""));
}

#[tokio::test]
async fn a_copy_or_a_change_goes_on_from_what_is_shared() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    server.ask("ses_a", "one").await;
    server.ask("ses_a", "two").await;
    let (_, copy) = server.send("POST", "session/ses_a/fork", json!({})).await;
    let copy = copy["data"]["id"].as_str().unwrap().to_owned();
    fixture.heard();
    server.ask(&copy, "aside").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert!(starts[0].contains("--fork-session") && starts[0].contains("--resume-session-at="));
    assert_eq!(said.len(), 1);
    assert!(said[0].starts_with("<fork-notice>") && said[0].ends_with("|aside"));

    let messages = server.settle("ses_a").await;
    let back = json!({"messageID":messages[2]["id"]});
    let (status, _) = server
        .send("POST", "session/ses_a/revert/stage", back)
        .await;
    assert_eq!(status, StatusCode::OK);
    server.ask("ses_a", "instead").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert!(starts[0].contains("--fork-session"));
    assert_eq!(said, ["instead"]);
}

#[tokio::test]
async fn a_stop_is_told_to_the_program_and_a_limit_to_the_user() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    server.ask("ses_a", "one").await;
    server.prompt("ses_a", "slow").await;
    for _ in 0..500 {
        let heard = fs::read_to_string(fixture.own().join("heard")).unwrap();
        if heard.contains("\"slow\"") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    server
        .send("POST", "session/ses_a/interrupt", json!({}))
        .await;
    let messages = server.settle("ses_a").await;
    assert_eq!(messages.last().unwrap()["error"]["type"], "aborted");
    server.ask("ses_a", "again").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    // What it had begun to say is not repeated to it.
    assert_eq!(
        (starts.len(), said),
        (1, vec!["one".into(), "slow".into(), "again".into()])
    );

    let mut events = server
        .http
        .get(format!(
            "{}/event?types=session.execution.failed",
            server.base
        ))
        .basic_auth("opencode", Some(PASSWORD))
        .send()
        .await
        .unwrap();
    server.prompt("ses_a", "limit").await;
    let mut seen = String::new();
    while !seen.contains("limit reached") {
        let more = tokio::time::timeout(Duration::from_secs(5), events.chunk());
        let more = more.await.unwrap_or_else(|_| panic!("{seen}"));
        seen += &String::from_utf8_lossy(&more.unwrap().unwrap());
    }
    assert!(seen.contains("(five hour). Resets at"), "{seen}");
}

#[tokio::test]
async fn a_lost_connection_is_waited_for_and_the_program_goes_on() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    server.ask("ses_a", "one").await;
    let answer = server.ask("ses_a", "unreached").await;
    assert_eq!(answer["content"][0]["text"], "back again", "{answer}");
    assert_eq!(answer["finish"], "stop", "{answer}");
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    // The question is not sent twice, and the program stays the same.
    assert_eq!(starts.len(), 1);
    assert_eq!(said[..2], ["one", "unreached"]);
    assert!(
        said.len() == 3 && said[2].contains("connection"),
        "{said:?}"
    );
    server.ask("ses_a", "two").await;
    assert_eq!(told(&fixture.heard()).1, ["two"]);

    let body = json!({"id":"msg_sum"});
    let (status, _) = server.send("POST", "session/ses_a/compact", body).await;
    assert_eq!(status, StatusCode::OK);
    let messages = server.settle("ses_a").await;
    let summed = messages.iter().find(|item| item["id"] == "msg_sum");
    let summed = summed.unwrap();
    assert_eq!(summed["status"], "completed", "{summed}");
    assert_eq!(summed["summary"], "## Objective\n- Summed up");
}

#[tokio::test]
async fn a_steered_message_cuts_the_step_of_the_program() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    server.ask("ses_a", "one").await;
    server.prompt("ses_a", "slow").await;
    for _ in 0..500 {
        let heard = fs::read_to_string(fixture.own().join("heard")).unwrap();
        if heard.contains("\"slow\"") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let now = json!({"text":"look here","delivery":"steer"});
    server.send("POST", "session/ses_a/prompt", now).await;
    let messages = server.settle("ses_a").await;
    let last = messages.last().unwrap();
    assert_eq!(last["finish"], "stop", "{messages:?}");
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert_eq!((starts.len(), said.len()), (1, 3), "{said:?}");
    assert!(
        said[2].contains("came while you were working") && said[2].ends_with("look here"),
        "{said:?}"
    );
}

#[tokio::test]
async fn who_else_works_in_the_folder_is_told_without_starting_again() {
    let fixture = Fixture::new();
    let server = fixture.connected("ses_a").await;
    server.ask("ses_a", "one").await;
    let model = json!({"providerID":"claude-agent","id":"opus"});
    let other = json!({"id":"ses_b","title":"Beside","model":model});
    server.send("POST", "session", other).await;
    server.prompt("ses_b", "slow").await;
    fixture.heard();
    server.ask("ses_a", "two").await;
    let heard = fixture.heard();
    let (_, said) = told(&heard);
    let own = said.iter().find(|text| text.ends_with("|two")).unwrap();
    assert!(own.starts_with("ArcCode project context") && own.contains("Beside"));

    // What was only true then does not make the program read everything again.
    server
        .send("POST", "session/ses_b/interrupt", json!({}))
        .await;
    server.settle("ses_b").await;
    fixture.heard();
    server.ask("ses_a", "three").await;
    let heard = fixture.heard();
    let (starts, said) = told(&heard);
    assert!(starts.is_empty(), "{starts:?}");
    assert_eq!(said, ["three"]);
}
