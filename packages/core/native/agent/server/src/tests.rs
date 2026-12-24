use super::Store;
use serde_json::{Value, json};
use tempfile::NamedTempFile;

fn fixture() -> (NamedTempFile, Store) {
    let file = NamedTempFile::new().unwrap();
    let db = rusqlite::Connection::open(file.path()).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL;
        CREATE TABLE kv(key TEXT PRIMARY KEY,value TEXT NOT NULL,time_created INTEGER NOT NULL,time_updated INTEGER NOT NULL);
        CREATE TABLE space(space TEXT NOT NULL,key TEXT NOT NULL,value TEXT,revision INTEGER NOT NULL,PRIMARY KEY(space,key));
        CREATE INDEX space_revision_idx ON space(space,revision);").unwrap();
    let store = Store::open(file.path()).unwrap();
    (file, store)
}

fn run(store: &mut Store, cmd: Value) -> Value {
    serde_json::from_str(&store.execute(&cmd.to_string()).unwrap()).unwrap()
}

#[test]
fn does_not_create_missing_files_or_accept_empty_databases() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing");
    assert!(Store::open(&path).is_err());
    assert!(!path.exists());
    let file = NamedTempFile::new().unwrap();
    assert!(Store::open(file.path()).is_err());
}

#[test]
fn atomic_batches_and_restart() {
    let (file, mut db) = fixture();
    let create = json!({"op":"epoch","id":"original","reset":false});
    assert_eq!(run(&mut db, create), "original");
    let rollback = json!({"op":"write","changes":[{"space":"a","key":"a","value":"1"},{"space":"","key":"epoch","value":null}]});
    assert!(db.execute(&rollback.to_string()).is_err());
    let write = json!({"op":"write","changes":[
        {"space":"b","key":"x","value":null},{"space":"a","key":"a","value":"first"},
        {"space":"a","key":"a","value":null},{"space":"a","key":"a","value":null},{"space":"a","key":"a","value":"last"}
    ]});
    let reply = run(&mut db, write);
    assert_eq!(
        reply["heads"],
        json!([{"space":"b","revision":0},{"space":"a","revision":3}])
    );
    assert_eq!(reply["written"].as_array().unwrap().len(), 3);
    drop(db);
    let mut db = Store::open(file.path()).unwrap();
    assert_eq!(
        run(&mut db, json!({"op":"epoch","id":"new","reset":false})),
        "original"
    );
    let sync = json!({"op":"sync","epoch":"original","requests":[{"space":"a","cursor":"original.0"}],"budget":500});
    assert_eq!(
        run(&mut db, sync)[0]["entries"],
        json!([{"key":"a","value":"last"}])
    );
    assert_eq!(
        run(&mut db, json!({"op":"epoch","id":"new","reset":true})),
        "new"
    );
}

#[test]
fn pagination_tracks_concurrent_updates_and_expired_cursors() {
    let (file, mut db) = fixture();
    let mut other = Store::open(file.path()).unwrap();
    let write = |store: &mut Store, key: &str, v: Option<&str>| {
        run(
            store,
            json!({"op":"write","changes":[{"space":"s","key":key,"value":v}]}),
        )
    };
    let sync = |store: &mut Store, cursor: &str| {
        run(
            store,
            json!({"op":"sync","epoch":"e","requests":[{"space":"s","cursor":cursor},{"space":"b"}],"budget":1}),
        )
    };
    for key in ["a", "b", "c"] {
        write(&mut db, key, Some("v"));
    }
    for cursor in [
        "",
        "e.0.4",
        "e.+1",
        "e.1.0",
        "e.01.",
        "e.1.2.3",
        "e.9007199254740992",
        "old.3",
    ] {
        let pages = sync(&mut db, cursor);
        assert_eq!(pages.as_array().unwrap().len(), 1);
        assert_eq!(pages[0]["next"], "e.1.3");
    }
    write(&mut other, "b", Some("new"));
    let page = sync(&mut db, "e.1.3");
    assert_eq!(page[0]["entries"][0]["key"], "c");
    assert_eq!(page[0]["next"], "e.3");
    assert_eq!(sync(&mut db, "e.3")[0]["entries"][0]["value"], "new");
    for key in ["a", "b"] {
        write(&mut db, key, None);
    }
    let catch = |db: &mut Store, cursor: &str| {
        run(
            db,
            json!({"op":"catchUp","space":"s","epoch":"e","cursor":cursor,"budget":1}),
        )
    };
    assert_eq!(
        catch(&mut db, "e.4"),
        json!({"rows":null,"covered":0,"read":2})
    );
    run(&mut db, json!({"op":"purge","space":"s","limit":1}));
    assert_eq!(catch(&mut db, "e.4")["rows"], Value::Null);
    assert_eq!(catch(&mut db, "e.5")["covered"], 6);
    assert_eq!(sync(&mut db, "e.4")[0]["type"], "snapshot");
    assert_eq!(sync(&mut db, "e.5")[0]["deleted"], json!(["b"]));
}

#[test]
fn leases_exclude_competing_connections() {
    let (file, mut db) = fixture();
    let mut other = Store::open(file.path()).unwrap();
    let claim = |db: &mut Store, owner: &str, now: i64| {
        run(
            db,
            json!({"op":"claim","owner":owner,"key":"lease","now":now,"until":now+10}),
        )
    };
    assert_eq!(claim(&mut db, "a", 0), true);
    assert_eq!(claim(&mut db, "a", 5), true);
    run(
        &mut other,
        json!({"op":"release","owner":"b","key":"lease"}),
    );
    assert_eq!(claim(&mut other, "b", 14), false);
    assert_eq!(claim(&mut other, "b", 15), true);
    run(
        &mut other,
        json!({"op":"release","owner":"b","key":"lease"}),
    );
    assert_eq!(claim(&mut db, "a", 16), true);
}

#[test]
fn kv_scans_keep_raw_values_and_unicode_boundaries() {
    let (_file, mut db) = fixture();
    let value = r#"{"b":false,"a":1.0}"#;
    for key in [
        "alpha",
        "a:b",
        "a:a",
        "a:\u{10ffff}",
        "b",
        "\u{10ffff}",
        "\u{10ffff}a",
    ] {
        run(&mut db, json!({"op":"set","key":key,"value":value,"now":3}));
    }
    let scan = |db: &mut Store, prefix: &str, after: Option<&str>| {
        run(
            db,
            json!({"op":"scan","prefix":prefix,"limit":2,"after":after}),
        )
    };
    assert_eq!(scan(&mut db, "a:", None)["next"], "a:b");
    assert_eq!(
        scan(&mut db, "a:", Some("a:b"))["entries"],
        json!([{"key":"a:\u{10ffff}","value":value}])
    );
    assert_eq!(
        scan(&mut db, "\u{10ffff}", None)["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    run(&mut db, json!({"op":"remove","key":"b"}));
    assert_eq!(run(&mut db, json!({"op":"get","key":"b"})), Value::Null);
}
