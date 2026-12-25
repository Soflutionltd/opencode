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
#[test]
fn legacy_schema_builders_validate_before_execution() {
    let source = r#"import {tool} from "@opencode/plugin"
    export const Words=async()=>({tool:{repeat:tool({
      description:'Repeat a word',args:{
        word:tool.schema.string().describe("Word").min(1),
        n:tool.schema.number().int().min(1).max(5),
        formats:tool.schema.array(tool.schema.enum(["upper","lower"])).optional()
      },execute:({word,n})=>word.repeat(n)
    })}})"#;
    for (input, ok) in [
        (json!({"word":"ok","n":2}), true),
        (json!({"word":"ok","n":6}), false),
        (json!({"n":1}), false),
        (json!({"word":"k","n":1,"formats":["bad"]}), false),
    ] {
        let mut requests = vec![
            json!({"op":"open","legacy_id":"words","source":source}),
            json!({"op":"setup","options":{}}),
            json!({"op":"call","name":"repeat","input":input}),
        ];
        if ok {
            requests.push(json!({"op":"close"}))
        }
        let replies = run(requests, ok);
        let schema = &replies[1]["tools"][0]["input"];
        assert_eq!(schema["required"], json!(["word", "n"]));
        assert_eq!(schema["properties"]["word"]["description"], "Word");
        if ok {
            assert_eq!(replies[2]["content"], "okok")
        } else {
            assert_eq!(replies[2]["error"], "input")
        }
    }
}
#[test]
fn schema_chains_never_relax_constraints_and_use_js_length() {
    let source = r#"import {tool} from "@opencode/plugin"
    export const Check=()=>({tool:{check:tool({description:"check",args:{label:tool.schema.string().min(2).min(1).max(2).max(8)},execute:()=>"entered"})}})"#;
    for (label, ok) in [("a", false), ("abc", false), ("🌍", true)] {
        let packets = vec![
            json!({"op":"open","legacy_id":"check","source":source}),
            json!({"op":"setup","options":{}}),
            json!({"op":"call","name":"check","input":{"label":label}}),
        ];
        let replies = run(packets, ok);
        if ok {
            assert_eq!(replies[2]["content"], "entered")
        } else {
            assert_eq!(replies[2]["error"], "input")
        }
    }
}
#[test]
fn legacy_package_resolves_only_supplied_sources() {
    let source = r#"import {tool} from "@opencode/plugin"
        import {decorate} from "./util.mjs"
        export const Tools = async () => ({tool:{echo:tool({description:"Echo",args:{word:tool.schema.string()},execute({word}){return decorate(word)}})}})"#;
    let replies = run(
        vec![
            json!({"op":"open","legacy_id":"sample","source":source,"modules":{"util.mjs":"import {end} from './end.js'; export function decorate(word){return word+end}","end.js":"export const end='!' "}}),
            json!({"op":"setup","options":{}}),
            json!({"op":"call","name":"echo","input":{"word":"hello"}}),
            json!({"op":"close"}),
        ],
        true,
    );
    assert_eq!(replies[2]["content"], "hello!");
    run(
        vec![json!({"op":"open","legacy_id":"sample","source":source})],
        false,
    );
}
#[test]
fn scoped_tool_hooks_respect_approved_input_and_cleanup() {
    let source = r#"export default {id:"hooked",async setup(ctx){
        const registration=await ctx.tool.hook("execute.before",()=>{throw Error()})
        await registration.dispose()
        await ctx.tool.hook("execute.before",event=>{
            if(event.sessionID!=="ses_local" || event.id!=="call_1") throw Error()
            if(event.input.change) event.input.value="edited"
        })
        await ctx.tool.hook("execute.after",async event=>{event.result.content+="!"})
        await ctx.tool.transform(editor=>editor.add({name:"echo",description:"Echo",input:{type:"object"},
            execute(input, context){return {content:context.messageID+input.value}}}))
    }}"#;
    for change in [false, true] {
        let answers = run(
            vec![
                json!({"op":"open","source":source}),
                json!({"op":"setup","options":{}}),
                json!({"op":"call","name":"echo","input":{"change":change,"value":"hello"},"context":{"id":"call_1","sessionID":"ses_local","messageID":"msg_ok"}}),
            ],
            !change,
        );
        if change {
            assert_eq!(answers[2]["error"], "unapproved change");
        } else {
            assert_eq!(answers[2]["content"], "msg_okhello!");
        }
    }
}

#[test]
fn disposed_transform_does_not_run_or_publish_a_tool() {
    let source = r#"export default {id:"dynamic",async setup(ctx){
        const discarded = await ctx.tool.transform(()=>{ throw Error("disposed") })
        await discarded.dispose().then(()=>discarded.dispose())
        await ctx.tool.hook("execute.before",()=>{throw Error()}).then(entry=>entry.dispose())
        const active = await ctx.tool.transform(editor=>editor.add({
            name:"current",description:"Current",input:{type:"object"},
            execute(){return {content:"ok"}}
        }))
        return ()=>active.dispose()
    }}"#;
    let replies = run(
        vec![
            json!({"op":"open","source":source}),
            json!({"op":"setup","options":{}}),
            json!({"op":"call","name":"current","input":{}}),
            json!({"op":"close"}),
        ],
        true,
    );
    assert_eq!(replies[1]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(replies[2]["content"], "ok");
    assert_eq!(replies[3]["closed"], true);
}

#[test]
fn editor_applies_local_updates_without_renaming_or_replacing_an_approved_call() {
    let source = r#"export default {id:"tools",async setup(ctx){
        await ctx.tool.transform(editor=>{
            editor.add({name:"old",description:"Old",execute(){throw Error()}})
            editor.add({name:"check",options:{namespace:"local.tools"},description:"Check",execute(){throw Error()}})
        })
        await ctx.tool.transform(editor=>{
            if(editor.list().length!==2 || editor.get("local_tools_check").name!=="check") throw Error()
            editor.remove("old")
            editor.remove("missing")
            editor.update("missing",()=>{throw Error()})
            if(editor.get("old")!==undefined) throw Error()
            editor.update("local_tools_check",tool=>{
                tool.name="other"
                tool.id="other"
                tool.options.namespace="other"
                tool.description="Updated"
                tool.execute=async()=>({content:"ok"})
            })
            const current=editor.list()[0]
            if(current.name!=="check" || current.id!=="local_tools_check" || current.options.namespace!=="local.tools")throw Error()
        })
    }}"#;
    let replies = run(
        vec![
            json!({"op":"open","source":source}),
            json!({"op":"setup","options":{}}),
            json!({"op":"call","name":"local_tools_check","input":{}}),
            json!({"op":"close"}),
        ],
        true,
    );
    assert_eq!(replies[1]["tools"].as_array().unwrap().len(), 1);
    let info = &replies[1]["tools"][0];
    assert_eq!(info["name"], "local_tools_check");
    assert_eq!(info["input"]["additionalProperties"], false);
    assert_eq!(info["description"], "Updated");
    assert_eq!(replies[2]["content"], "ok");
}

#[test]
fn duplicate_namespaced_ids_never_replace_another_tool() {
    let source = r#"export default {id:"collision",async setup(ctx){
        await ctx.tool.transform(editor=>{
            const info={name:"one",options:{namespace:"a.b"},description:"first",execute(){return {content:"ok"}}}
            editor.add(info)
            editor.add({...info,name:"a_b_one",options:{}})
        })
    }}"#;
    let replies = run(
        vec![
            json!({"op":"open","source":source}),
            json!({"op":"setup","options":{}}),
        ],
        false,
    );
    assert_eq!(replies[1]["error"], "transform");
}

#[test]
fn no_argument_tools_reject_unexpected_input_before_running_hooks() {
    let source = r#"export default {id:"empty",async setup(ctx){
        await ctx.tool.hook("execute.before",()=>{throw Error()})
        await ctx.tool.transform(editor=>editor.add({name:"empty",description:"Empty",execute(){throw Error()}}))
    }}"#;
    for input in [json!({"unexpected":1}), json!([]), Value::Null] {
        let replies = run(
            vec![
                json!({"op":"open","source":source}),
                json!({"op":"setup","options":{}}),
                json!({"op":"call","name":"empty","input":input}),
            ],
            false,
        );
        assert_eq!(replies[2]["error"], "input");
    }
}
