//! Behavior shared with the main server's tools, checked on real files.
use arccode_tools::{Change, Output, Prepared, Root, open};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::atomic::AtomicBool};

fn prepare(root: &Path, tool: &str, input: Value) -> Result<Prepared, String> {
    let root = Root {
        directory: root.to_owned(),
        home: None,
        outputs: None,
        temporary: None,
    };
    open(&root, tool, &input)
        .unwrap()?
        .prepare(|_| true, &AtomicBool::new(false))
}

fn change(root: &Path, tool: &str, input: Value) -> Change {
    match prepare(root, tool, input) {
        Ok(Prepared::Change(change)) => change,
        Ok(Prepared::Done(output)) => panic!("{output:?}"),
        Err(reason) => panic!("{reason}"),
    }
}

fn call(root: &Path, tool: &str, input: Value) -> Result<Output, String> {
    match prepare(root, tool, input)? {
        Prepared::Done(output) => Ok(output),
        Prepared::Change(change) => change.commit(),
    }
}

fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

#[test]
fn an_edit_keeps_line_endings_byte_order_mark_and_other_lines() {
    let dir = folder(&[("f", "\u{feff}a “x”\r\nkeep  \nb\r\n")]);
    let input = json!({"path":"f","oldString":"a \"x\"\nkeep  ","newString":"z\nkeep  "});
    call(dir.path(), "edit", input).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("f")).unwrap(),
        "\u{feff}z\r\nkeep  \nb\r\n"
    );
}

#[test]
fn nothing_is_written_over_a_file_that_changed_during_approval() {
    let dir = folder(&[("f", "one\n")]);
    let edit = change(
        dir.path(),
        "edit",
        json!({"path":"f","oldString":"one","newString":"two"}),
    );
    let write = change(dir.path(), "write", json!({"path":"new","content":"mine"}));
    fs::write(dir.path().join("f"), "one\nadded\n").unwrap();
    fs::write(dir.path().join("new"), "theirs").unwrap();
    assert!(
        edit.commit()
            .unwrap_err()
            .contains("changed since it was read")
    );
    assert!(
        write
            .commit()
            .unwrap_err()
            .contains("changed since it was read")
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("f")).unwrap(),
        "one\nadded\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("new")).unwrap(),
        "theirs"
    );
}

#[test]
fn text_that_is_not_utf8_is_never_rewritten() {
    let dir = folder(&[]);
    fs::write(dir.path().join("f"), b"a\xff\n").unwrap();
    let edit = prepare(
        dir.path(),
        "edit",
        json!({"path":"f","oldString":"a","newString":"b"}),
    );
    assert!(edit.err().unwrap().contains("not valid UTF-8"));
}

#[test]
fn a_failed_match_waits_for_approval_before_it_is_told() {
    let dir = folder(&[("f", "one\n")]);
    let edit = change(
        dir.path(),
        "edit",
        json!({"path":"f","oldString":"none","newString":"two"}),
    );
    assert_eq!((edit.ask.action, &edit.ask.metadata), ("edit", &json!({})));
    assert!(edit.commit().is_err());
}

#[test]
fn a_patch_is_checked_whole_before_its_first_write() {
    let dir = folder(&[("a", "1\n2\n"), ("b", "x\n")]);
    let patch = |body: &str| json!({"patchText":format!("*** Begin Patch\n{body}\n*** End Patch")});
    let bad = "*** Add File: new\n+n\n*** Update File: b\n@@\n-absent\n+y";
    assert!(
        call(dir.path(), "patch", patch(bad))
            .unwrap_err()
            .contains("Failed to find expected lines")
    );
    assert!(!dir.path().join("new").exists());
    let good = "*** Update File: a\n*** Move to: c/a\n@@\n 1\n-2\n+3\n*** Delete File: b\n*** Add File: new\n+n";
    let change = change(dir.path(), "patch", patch(good));
    assert_eq!(change.ask.resources, ["a", "c/a", "b", "new"]);
    let output = change.commit().unwrap();
    assert_eq!(
        output.text,
        "Success. Updated the following files:\nM c/a\nD b\nA new"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("c/a")).unwrap(),
        "1\n3\n"
    );
    assert!(!dir.path().join("a").exists() && !dir.path().join("b").exists());
}

#[test]
fn paths_outside_the_project_name_the_folder_to_approve() {
    let dir = folder(&[]);
    let far = folder(&[("f", "x")]);
    let root = Root {
        directory: dir.path().join("p"),
        home: Some(far.path().to_owned()),
        outputs: None,
        temporary: None,
    };
    let asks = |tool: &str, input: Value| {
        let call = open(&root, tool, &input).unwrap().ok().unwrap();
        call.asks
            .into_iter()
            .map(|ask| (ask.action, ask.resources))
            .collect::<Vec<_>>()
    };
    let glob = |path: &Path| path.join("*").display().to_string();
    // "Always" covers the whole repository a path outside is in.
    fs::create_dir_all(far.path().join("repo/.git")).unwrap();
    let kept = |path| {
        let mut call = open(&root, "write", &json!({"path":path,"content":""}))
            .unwrap()
            .unwrap();
        call.asks.remove(0).save
    };
    assert_eq!(kept("~/repo/src/f"), [glob(&far.path().join("repo"))]);
    assert_eq!(kept("~/f"), [glob(far.path())]);
    let read = asks("read", json!({"path":"~/f"}));
    assert_eq!(read[0], ("external_directory", vec![glob(far.path())]));
    assert_eq!(read[1].0, "read");
    assert_eq!(
        asks("write", json!({"path":"../x","content":""}))[0].1,
        [glob(dir.path())]
    );
    // A neighbour that shares the project's name as a prefix is outside too.
    assert_eq!(
        asks("glob", json!({"pattern":"*","path":"../pp"}))[0].1,
        [glob(&dir.path().join("pp"))]
    );
    assert_eq!(
        asks("read", json!({"path":"a/../b"})),
        [("read", vec!["b".to_owned()])]
    );
}

#[test]
fn a_page_says_where_the_next_one_starts() {
    let body = (1..=2500)
        .map(|line| format!("l{line}\n"))
        .collect::<String>();
    let dir = folder(&[
        ("f", &body),
        ("wide", &format!("a\n{}\nb\n", "x".repeat(60_000))),
    ]);
    let read = |input: Value| call(dir.path(), "read", input).unwrap().text;
    let page = read(json!({"path":"f"}));
    assert!(page.starts_with("Read file f, lines 1-2000\n1: l1\n"));
    assert!(page.ends_with("2000: l2000\n[Output truncated. Continue reading with offset: 2001]"));
    assert_eq!(
        read(json!({"path":"f","offset":-1})),
        "Read file f, lines 2500-2500\n2500: l2500"
    );
    assert!(
        read(json!({"path":"wide"}))
            .ends_with("1: a\n[Output truncated. Continue reading with offset: 2]")
    );
    assert!(read(json!({"path":"wide","offset":2})).contains("line 2 is 59 KB"));
    assert!(read(json!({"path":"wide","offset":9})).contains("past the end; the file has 3 lines"));
}

#[test]
fn searches_follow_ignore_files_and_stop_when_asked() {
    let dir = folder(&[
        (".ignore", "skip\n"),
        ("skip", "hit"),
        ("a", "hit\n"),
        (".h", "hit\n"),
        ("bin", "\0hit"),
    ]);
    let grep = call(dir.path(), "grep", json!({"pattern":"hit"})).unwrap();
    assert_eq!(grep.metadata["matches"], 2, "{}", grep.text);
    // As in ripgrep, a glob the caller names wins over ignore files, though not over hidden ones.
    let glob = call(dir.path(), "glob", json!({"pattern":"*"})).unwrap();
    assert_eq!(glob.metadata["count"], 3, "{}", glob.text);
    let root = Root {
        directory: dir.path().to_owned(),
        home: None,
        outputs: None,
        temporary: None,
    };
    let call = open(&root, "grep", &json!({"pattern":"hit"}))
        .unwrap()
        .ok()
        .unwrap();
    let Ok(Prepared::Done(stopped)) = call.prepare(|_| true, &AtomicBool::new(true)) else {
        panic!()
    };
    assert_eq!(stopped.metadata["matches"], 0);
}

#[test]
fn a_command_asks_for_each_part_and_for_directories_outside() {
    let dir = folder(&[("sub/f", "")]);
    let root = Root {
        directory: dir.path().into(),
        home: None,
        outputs: Some("/saved".into()),
        temporary: None,
    };
    let asks = |input| {
        let request = arccode_tools::shell::open(&root, &input).unwrap();
        let asks = request
            .asks
            .into_iter()
            .map(|ask| (ask.action, ask.resources));
        (asks.collect::<Vec<_>>(), request.opaque)
    };
    let names = |names: &[&str]| {
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        asks(json!({"command":"cd sub && git status; echo $(date)"})),
        (
            vec![("shell", names(&["git status", "echo $(date)", "date"]))],
            None
        )
    );
    assert_eq!(asks(json!({"command":"cd sub"})), (vec![], None));
    assert_eq!(
        asks(json!({"command":"cd ../../etc && ls","workdir":"/usr/lib"})).0,
        [
            ("external_directory", names(&["/usr/lib/*", "/etc/*"])),
            ("shell", names(&["ls"])),
        ]
    );
    let hidden = asks(json!({"command":"eval \"$x\" ((("}));
    assert_eq!(hidden.0[0], ("external_directory", names(&["*"])));
    assert!(hidden.1.is_some());
    // Output a command saved can be read back without asking again.
    let read = open(&root, "read", &json!({"path":"/saved/sh_1.out"}))
        .unwrap()
        .unwrap();
    assert_eq!(read.asks.len(), 1);
    assert_eq!(read.asks[0].action, "read");
}
