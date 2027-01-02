use super::*;

fn fixture() -> Store {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    db.execute_batch("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES ('p','/p',0,0,'[]'),('q','/q',0,0,'[]');
    INSERT INTO session_v2(id,project_id,directory,title,slug,version,time_created,time_updated,workspace_id) VALUES
      ('ses_here','p','/p','Current','','',0,0,NULL),('ses_source','p','/p','Website','','',0,0,NULL),
      ('ses_folder','p','/other','Other folder','','',0,0,NULL),('ses_project','q','/p','Other project','','',0,0,NULL),
      ('ses_workspace','p','/p','Other workspace','','',0,0,'w');
    UPDATE session_v2 SET time_archived=2 WHERE id='ses_source';").unwrap();
    Store(db, None)
}

fn insert(db: &Store, session: &str, seq: i64, kind: &str, body: Value) {
    db.0.execute(
        "INSERT INTO session_message VALUES(?1,?2,?3,?4,?4,?4,?5)",
        params![
            format!("msg_{session}_{seq}"),
            session,
            kind,
            seq,
            body.to_string()
        ],
    )
    .unwrap();
}

fn run(db: &Store, input: Value, mode: Mode) -> Value {
    let mut search = Search::new(serde_json::from_value(input).unwrap(), mode);
    let mut after = None;
    loop {
        let batch = db
            .history_batch("ses_here", "/p", &search.request, after)
            .unwrap();
        after = search.consume(batch).unwrap();
        if after.is_none() {
            return search.finish();
        }
    }
}

#[test]
fn references_are_scoped_to_the_request_and_exact_target() {
    let db = fixture();
    insert(
        &db,
        "ses_here",
        1,
        "user",
        json!({"text":"See @session:ses_folder?message=msg_ref and @session:ses_project."}),
    );
    let target = |id, message| {
        db.referenced_home("ses_here", "msg_ses_here_1", id, message)
            .unwrap()
    };
    assert_eq!(target("ses_folder", Some("msg_ref")), Some("/other".into()));
    assert_eq!(target("ses_folder", None), None);
    assert_eq!(target("ses_folder", Some("msg_re")), None);
    assert_eq!(target("ses_project", None), Some("/p".into()));
    assert_eq!(target("ses_source", None), None);
    insert(
        &db,
        "ses_here",
        2,
        "user",
        json!({"text":"@session:ses_folder", "metadata":{"sessionOrigin":"agent"}}),
    );
    assert_eq!(
        db.referenced_home("ses_here", "msg_ses_here_2", "ses_folder", None)
            .unwrap(),
        None
    );
}

#[test]
fn scratch_history_requires_the_exact_eligible_chat() {
    let db = fixture();
    db.0.execute_batch("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES ('scratch-test','/p',0,0,'[]'); UPDATE session_v2 SET project_id='scratch-test' WHERE project_id='p';").unwrap();
    let root = |id| db.history_root("scratch-test", "/p", id).unwrap();
    assert_eq!(root(None), None);
    for id in ["ses_project", "ses_folder", "ses_workspace", "ses_missing"] {
        assert_eq!(root(Some(id)), None);
    }
    assert_eq!(root(Some("ses_source")).as_deref(), Some("ses_source"));
    let request = Request {
        session: Some("ses_source".into()),
        ..Request::default()
    };
    let listing = db.history_list("ses_source", "/p", &request).unwrap();
    assert_eq!(listing["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(listing["sessions"][0]["sessionID"], "ses_source");
    db.0.execute_batch("UPDATE session_v2 SET metadata='{\"locked\":true}' WHERE id='ses_source'")
        .unwrap();
    assert_eq!(root(Some("ses_source")), None);
}

#[test]
fn vague_request_retrieves_the_review_and_its_source_across_compaction() {
    let db = fixture();
    for i in 0..130 {
        insert(
            &db,
            "ses_here",
            i,
            "user",
            json!({"text":"another software review"}),
        );
    }
    insert(
        &db,
        "ses_source",
        1,
        "user",
        json!({"text":"https://video.example/watch?v=123"}),
    );
    insert(
        &db,
        "ses_source",
        2,
        "assistant",
        json!({"content":[{"type":"reasoning","text":"internal"},{"type":"tool","text":"internal"},{"type":"text","text":format!("Analyse : Studio est un éditeur visuel. {}", "Composants réutilisables. ".repeat(16))}]}),
    );
    insert(
        &db,
        "ses_source",
        3,
        "compaction",
        json!({"summary":"internal"}),
    );
    insert(&db, "ses_source", 4, "user", json!({"text":"Merci"}));
    db.0.execute_batch("PRAGMA query_only=ON").unwrap();
    let out = run(
        &db,
        json!({"query":"Dans l’autre conversation on avait étudié un autre logiciel", "otherOnly":true}),
        Mode::Search,
    );
    let first = &out["matches"][0];
    assert_eq!(first["messageID"], "msg_ses_source_2");
    assert_eq!(
        first["link"],
        "soflution-opencode-live://session/ses_source?message=msg_ses_source_2"
    );
    let read = run(
        &db,
        json!({"sessionID":first["sessionID"],"messageID":first["messageID"]}),
        Mode::Read,
    );
    assert!(
        read["matches"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("video.example")
    );
    assert_eq!(read["matches"][2]["snippet"], "Merci");
    assert!(!read.to_string().contains("internal"));
    assert_eq!(
        run(&db, json!({"query":"internal"}), Mode::Search)["status"],
        "empty"
    );
    assert_eq!(
        run(&db, json!({"query":"editeur","exact":true}), Mode::Search)["matches"][0]["role"],
        "assistant"
    );
}

#[test]
fn scope_and_redaction_apply_to_direct_reads_and_search() {
    let db = fixture();
    for id in ["ses_folder", "ses_project", "ses_workspace"] {
        insert(&db, id, 1, "user", json!({"text":"forbidden"}));
        assert_eq!(
            run(&db, json!({"sessionID":id}), Mode::Read)["status"],
            "empty"
        );
    }
    insert(&db, "ses_source", 1, "user", json!({"text":"forbidden"}));
    insert(&db, "ses_source", 2, "location-switched", json!({}));
    insert(
        &db,
        "ses_source",
        3,
        "user",
        json!({"text":"password: forbidden"}),
    );
    insert(
        &db,
        "ses_source",
        4,
        "user",
        json!({"text":"forbidden","metadata":{"sessionOrigin":{"sessionID":"ses_folder"}}}),
    );
    insert(
        &db,
        "ses_source",
        5,
        "user",
        json!({"text":"OK","files":[{"name":".env","mime":"text/plain","data":BASE64_STANDARD.encode("forbidden")}]}),
    );
    let search = run(&db, json!({"query":"forbidden"}), Mode::Search);
    assert_eq!(search["status"], "incomplete");
    assert_eq!(search["matches"], json!([]));
    let view = run(&db, json!({"sessionID":"ses_source"}), Mode::Read);
    assert_eq!(view["matches"][0]["snippet"], "OK");
    assert!(!view.to_string().contains("forbidden"));
    let list = db
        .history_list(
            "ses_here",
            "/p",
            &Request {
                other_only: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(list["sessions"][0]["archived"], true);
}

#[test]
fn inbox_permissions_and_long_message_continuations() {
    let db = fixture();
    let content = format!("{}fin", "élément ".repeat(900));
    insert(&db, "ses_source", 1, "user", json!({"text":content}));
    let input = json!({"sessionID":"ses_source","messageID":"msg_ses_source_1"});
    let page = run(&db, input.clone(), Mode::Read);
    assert_eq!(page["next"], 6000);
    let mut next = input.clone();
    next["offset"] = page["next"].clone();
    let end = run(&db, next, Mode::Read);
    assert!(end["next"].is_null());
    assert_eq!(
        format!(
            "{}{}",
            page["matches"][0]["snippet"].as_str().unwrap(),
            end["matches"][0]["snippet"].as_str().unwrap()
        ),
        content
    );
    for metadata in [json!({"projectInbox":true}), json!({"locked":true})] {
        db.0.execute(
            "UPDATE session_v2 SET metadata=? WHERE id='ses_source'",
            [metadata.to_string()],
        )
        .unwrap();
        assert_eq!(run(&db, input.clone(), Mode::Read)["status"], "empty");
    }
    db.0.execute_batch(
        "UPDATE session_v2 SET metadata=NULL,permission='[{}]' WHERE id='ses_source'",
    )
    .unwrap();
    assert_eq!(run(&db, input, Mode::Read)["status"], "empty");
}

#[test]
fn multiple_batches_text_attachments_and_stable_pages() {
    let db = fixture();
    for i in 0..139 {
        insert(
            &db,
            "ses_source",
            i,
            "user",
            json!({"text":format!("notebook {i}")}),
        );
    }
    insert(
        &db,
        "ses_source",
        139,
        "user",
        json!({"files":[{"name":"brief.md","mime":"text/markdown","data":BASE64_STANDARD.encode("Choix définitif : lilas") }]}),
    );
    for query in ["brief.md", "definitif", "lilas"] {
        assert_eq!(
            run(&db, json!({"query":query,"exact":true}), Mode::Search)["matches"][0]["messageID"],
            "msg_ses_source_139"
        );
    }
    let page = run(
        &db,
        json!({"sessionID":"ses_source","offset":127,"limit":3}),
        Mode::Read,
    );
    assert_eq!(page["next"], 130);
    assert_eq!(page["matches"][2]["snippet"], "notebook 129");
    let page = run(
        &db,
        json!({"query":"notebook","limit":2,"offset":2}),
        Mode::Search,
    );
    assert_eq!(page["next"], 4);
    assert_eq!(page["matches"][0]["snippet"], "notebook 136");
}
