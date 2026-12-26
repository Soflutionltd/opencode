//! Runs JSON lines `{root, tool, input}` from stdin with every approval granted.
use arccode_tools::{Prepared, Root, open};
use serde_json::{Value, json};
use std::{io::BufRead, sync::atomic::AtomicBool};

fn main() {
    for line in std::io::stdin().lock().lines() {
        let line: Value = serde_json::from_str(&line.expect("stdin")).expect("JSON");
        let root = Root {
            directory: line["root"].as_str().expect("root").into(),
            home: None,
            outputs: None,
            temporary: None,
        };
        let result = open(&root, line["tool"].as_str().expect("tool"), &line["input"])
            .expect("known tool")
            .and_then(|call| call.prepare(|_| true, &AtomicBool::new(false)))
            .and_then(|done| match done {
                Prepared::Done(output) => Ok(output),
                Prepared::Change(change) => change.commit(),
            });
        println!(
            "{}",
            match result {
                Ok(output) => json!({"ok":output.text,"metadata":output.metadata}),
                Err(reason) => json!({"error":reason}),
            }
        );
    }
}
