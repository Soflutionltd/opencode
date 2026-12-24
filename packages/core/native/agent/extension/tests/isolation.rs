use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn run(requests: Vec<Value>, success: bool) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_arccode-extension"))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut replies = Vec::new();
    for request in requests {
        writeln!(input, "{request}").unwrap();
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        replies.push(serde_json::from_str(&line).unwrap());
    }
    drop(input);
    assert_eq!(child.wait().unwrap().success(), success);
    replies
}

const PLUGIN: &str = r#"export default {
  id: "counter",
  async setup(context) {
    let calls = 0
    await context.tool.transform(editor=>editor.add({
      name:"count", description:"Count calls", input:{type:"object"},
      async execute({text}) {
        if(typeof process !== "undefined" || typeof require !== "undefined" ||
           typeof Bun !== "undefined" || typeof fetch !== "undefined") throw Error()
        return {content: context.options.prefix + (++calls) + text}
      }
    }))
    return () => { if (calls!==2) throw Error() }
  }
}"#;

#[test]
fn separate_generations_keep_private_state_and_cleanup() {
    for _ in 0..2 {
        let replies = run(
            vec![
                json!({"op":"open","source":PLUGIN}),
                json!({"op":"setup","options":{"prefix":"#"}}),
                json!({"op":"call","name":"count","input":{"text":"été"}}),
                json!({"op":"call","name":"count","input":{"text":"\n"}}),
                json!({"op":"close"}),
            ],
            true,
        );
        assert_eq!(replies[0]["id"], "counter");
        assert_eq!(replies[1]["tools"][0]["name"], "count");
        assert_eq!(replies[2]["content"], "#1été");
        assert_eq!(replies[3]["content"], "#2\n");
        assert_eq!(replies[4]["closed"], true);
    }
}
#[test]
fn rejects_imports_loops_and_invalid_modules() {
    for source in [
        "import 'node:fs';export default {}",
        "import './local.js';export default {}",
        "while(true){}",
        "throw new Error('not-for-output')",
        "export default 0",
    ] {
        let replies = run(vec![json!({"op":"open","source":source})], false);
        assert!(replies[0]["error"].is_string());
        assert!(!replies[0].to_string().contains("not-for-output"));
    }
}
#[test]
fn calls_require_registration() {
    let replies = run(
        vec![
            json!({"op":"open","source":PLUGIN}),
            json!({"op":"call","name":"count","input":{}}),
        ],
        false,
    );
    assert_eq!(replies[1]["error"], "unknown");
}

#[tokio::test]
async fn supervisor_serializes_concurrent_calls_and_rejects_closed_channels() {
    use arccode_agent_runtime::extension::Worker;
    let worker = Worker::spawn(std::path::Path::new(env!(
        "CARGO_BIN_EXE_arccode-extension"
    )))
    .unwrap();
    let open = json!({"op":"open","source":PLUGIN}).to_string();
    worker.request(&open).await.unwrap();
    worker
        .request(r##"{"op":"setup","options":{"prefix":"#"}}"##)
        .await
        .unwrap();
    let invoke = async |text: &str| {
        let request = json!({"op":"call","name":"count","input":{"text":text}});
        let reply = worker.request(&request.to_string()).await.unwrap();
        serde_json::from_str::<Value>(&reply).unwrap()
    };
    let (a, b) = tokio::join!(invoke("first"), invoke("second"));
    assert!(a["content"].as_str().unwrap().ends_with("first"));
    assert!(b["content"].as_str().unwrap().ends_with("second"));
    worker.close().await.unwrap();
    assert!(worker.request(&open).await.is_err());
}
#[test]
fn legacy_factories_and_plugin_helpers_run_without_host_imports() {
    for source in [
        r#"import {tool} from "@opencode/plugin"
           export const Upper = async () => ({ tool: { upper: tool({
               description:"Uppercase", args:{text:{type:"string"}},
               async execute({text}) {return text.toUpperCase()}
           }) }})"#,
        r#"export default async () => ({tool:{upper:{description:"Uppercase",args:{text:{type:"string"}},execute:({text})=>text.toUpperCase()}}});"#,
        r#"export default () => ({tool:{upper:{description:"Uppercase",args:{text:{type:"string"}},execute:({text})=>text.toUpperCase()}}})"#,
    ] {
        let replies = run(
            vec![
                json!({"op":"open","legacy_id":"upper","source":source}),
                json!({"op":"setup","options":{}}),
                json!({"op":"call","name":"upper","input":{"text":"été"}}),
                json!({"op":"close"}),
            ],
            true,
        );
        assert_eq!(
            replies[1]["tools"][0]["input"]["properties"]["text"]["type"],
            "string"
        );
        assert_eq!(replies[2]["content"], "ÉTÉ");
    }
    let source = format!(
        "import {{Plugin}} from \"@opencode/plugin\"; export default Plugin.define({})",
        PLUGIN.strip_prefix("export default ").unwrap()
    );
    let replies = run(
        vec![
            json!({"op":"open","source":source}),
            json!({"op":"setup","options":{}}),
        ],
        true,
    );
    assert_eq!(replies[1]["tools"][0]["name"], "count");
}
#[test]
fn legacy_unsupported_hooks_never_activate() {
    let source = "export default () => ({tool:{}, event:()=>{}})";
    let replies = run(
        vec![
            json!({"op":"open","legacy_id":"mixed","source":source}),
            json!({"op":"setup","options":{}}),
        ],
        false,
    );
    assert_eq!(replies[1]["error"], "setup");
}
