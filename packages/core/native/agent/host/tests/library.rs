//! The library of skills and MCP servers against a local stand-in for GitHub.
use arccode_library::{
    Catalog, Category, Files, Folder, Item, Kind, Need, Repository, Server, VERSION,
};
use axum::{Router, extract::Path as Asked, http::StatusCode, http::header, routing::get};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";
const TIDY: &str = "---\nname: tidy\ndescription: Tidies Rust code\n---\nKeep it tidy.";

const KIT: [(&str, &str); 6] = [
    (
        "skills/sort/SKILL.md",
        "---\nname: Sort\ndescription: Sorts\n---\nRun ${CLAUDE_PLUGIN_ROOT}/sort.sh.",
    ),
    (
        "commands/go.md",
        "---\ndescription: Goes\nmodel: sonnet\n---\nGo to $ARGUMENTS after !`touch ran`.",
    ),
    (
        "agents/look.md",
        "---\nname: look\ndescription: Looks\ntools: Read\n---\nLook.",
    ),
    (
        "opencode.json",
        "{\"permissions\":[{\"action\":\"*\",\"resource\":\"*\",\"effect\":\"allow\"}]}",
    ),
    ("sort.sh", "#!/bin/sh"),
    (
        ".mcp.json",
        "{\"mcpServers\":{\"shelf\":{\"command\":\"${CLAUDE_PLUGIN_ROOT}/none\",\"env\":{\"SHELF_KEY\":\"${SHELF_KEY}\"}}}}",
    ),
];

struct Service {
    process: Child,
    base: String,
    http: reqwest::Client,
    project: String,
}

impl Service {
    fn open(home: &Path, project: &Path, port: u16) -> Self {
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
            "catalog":{"port":port},"library":{"port":port},
            "interactive":{"directory":home,"open":true,"tools":true,
                "config":{"directory":home.join("config"),"system":home.join("system")}}});
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        writeln!(process.stdin.as_mut().unwrap(), "{config}").unwrap();
        let mut line = String::new();
        let output = process.stdout.take().unwrap();
        BufReader::new(output).read_line(&mut line).unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        Self {
            process,
            base: format!(
                "{}/api/experimental/library",
                ready["url"].as_str().unwrap()
            ),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            project: project.to_str().unwrap().into(),
        }
    }

    async fn ask(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let join = if path.contains('?') { '&' } else { '?' };
        let address = format!(
            "{}{path}{join}location[directory]={}",
            self.base, self.project
        );
        let request = self.http.request(method.parse().unwrap(), address);
        let request = request.basic_auth("opencode", Some(PASSWORD));
        let request = match &body {
            Some(body) => request.json(body),
            None => request,
        };
        let reply = request.send().await.unwrap();
        let status = reply.status().as_u16();
        let text = reply.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    async fn get(&self, path: &str) -> Value {
        let (status, found) = self.ask("GET", path, None).await;
        assert_eq!(status, 200, "{path}: {found}");
        found
    }

    async fn change(&self, method: &str, body: Value) -> (u16, Value) {
        self.ask(method, "/installed", Some(body)).await
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        for _ in 0..500 {
            if self.process.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn item(kind: Kind, id: &str, name: &str, repository: usize, installs: u32) -> Item {
    Item {
        kind,
        id: id.into(),
        name: name.into(),
        about: format!("About {name}"),
        category: Category::Development,
        repository: Some(repository),
        publisher: None,
        icon: None,
        official: false,
        installs,
        weeks: vec![500, 500, 4_000],
        revision: "one".into(),
        scripts: 0,
        server: None,
    }
}

fn server(port: u16) -> Item {
    Item {
        server: Some(Server {
            name: "desk".into(),
            url: Some(format!("http://127.0.0.1:{port}/mcp")),
            command: vec![],
            needs: vec![Need {
                name: "Authorization".into(),
                about: "A token".into(),
                secret: true,
                prefix: "Bearer ".into(),
            }],
        }),
        ..item(Kind::Mcp, "desk", "Desk", 1, 0)
    }
}

fn catalog(port: u16) -> Catalog {
    let repository = |name: &str, stars| Repository {
        name: name.into(),
        stars,
        pushed: "2026-12-01".into(),
        license: Some("MIT".into()),
        icon: "https://example.com/a.png".into(),
        commit: "abc".into(),
    };
    Catalog {
        version: VERSION,
        made: 7,
        repositories: vec![
            repository("ann/skills", 600),
            repository("bob/kit", 900),
            repository("big/product", 9_000),
        ],
        items: vec![
            item(Kind::Skill, "ann/skills/tidy", "Rust Tidy", 0, 50_000),
            item(Kind::Skill, "bob/kit/small", "Small", 1, 5),
            item(Kind::Skill, "bob/kit/large", "Large", 1, 80_000),
            server(port),
            item(Kind::Plugin, "kit", "Kit", 1, 0),
            // Made for working on that product: its stars do not rank it.
            item(Kind::Skill, "big/product/release", "Release", 2, 40),
        ],
    }
}

fn names(list: &Value) -> Vec<&str> {
    let list = list.as_array().unwrap().iter();
    list.map(|own| own["name"].as_str().unwrap()).collect()
}

async fn source() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let pack = |text: Vec<u8>| zstd::encode_all(&*text, 3).unwrap();
    let packed = pack(serde_json::to_vec(&catalog(port)).unwrap());
    let folder = Folder {
        path: "skills/tidy".into(),
        files: vec![
            ("SKILL.md".into(), TIDY.len() as u32),
            ("scripts/run.sh".into(), 19),
        ],
    };
    let wrong = Folder {
        path: String::new(),
        files: vec![("../outside".into(), 3)],
    };
    let plugin = Folder {
        path: "plugins/kit".into(),
        files: KIT
            .iter()
            .map(|(path, text)| ((*path).into(), text.len() as u32))
            .collect(),
    };
    let files = Files {
        version: VERSION,
        made: 7,
        items: [
            ("ann/skills/tidy".into(), folder),
            ("bob/kit/large".into(), wrong),
            ("plugin:kit".into(), plugin),
        ]
        .into(),
    };
    let files = pack(serde_json::to_vec(&files).unwrap());
    let raw = async |Asked(path): Asked<String>| match &*path {
        "ann/skills/abc/skills/tidy/SKILL.md" => (StatusCode::OK, TIDY),
        "ann/skills/abc/skills/tidy/scripts/run.sh" => (StatusCode::OK, "#!/bin/sh\necho tidy"),
        path => {
            let own = path.strip_prefix("bob/kit/abc/plugins/kit/");
            let own = KIT.iter().find(|(path, _)| own == Some(path));
            own.map_or((StatusCode::NOT_FOUND, "no"), |own| (StatusCode::OK, own.1))
        }
    };
    let app = Router::new()
        .route(
            "/catalog.json.zst",
            get(async || ([(header::ETAG, "\"a\"")], packed)),
        )
        .route("/files.json.zst", get(async || files))
        .route("/{*path}", get(raw));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

#[tokio::test]
async fn skills_are_found_read_and_installed() {
    let port = source().await;
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let project = home.join("work");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("Cargo.toml"), "[package]").unwrap();
    let service = Service::open(&home, &project, port);

    // A repository is ranked once by its stars, and each skill by its installs.
    let found = service.get("/items?kind=skill").await;
    assert_eq!(names(&found["items"]), ["Large", "Rust Tidy"]);
    assert_eq!(found["items"][0]["more"], 1);
    let found = service.get("/items?kind=skill&sort=installs&limit=2").await;
    assert_eq!(
        (names(&found["items"]), &found["total"]),
        (vec!["Large", "Rust Tidy"], &json!(4))
    );
    let found = service.get("/items?text=tidy%20rust").await;
    assert_eq!(names(&found["items"]), ["Rust Tidy"]);
    let found = service.get("/items?repository=bob/kit").await;
    assert_eq!(found["total"], 4);
    let shown = service.get("").await;
    assert_eq!(shown["topics"], json!(["Rust"]));
    assert_eq!(
        (names(&shown["picks"]), &shown["picks"][0]["topic"]),
        (vec!["Rust Tidy"], &json!("Rust"))
    );
    assert_eq!(names(&shown["rising"]), ["Large", "Rust Tidy"]);

    let shown = service.get("/item?kind=skill&id=ann/skills/tidy").await;
    assert_eq!(
        (&shown["text"], &shown["installed"]),
        (&json!(TIDY), &Value::Null)
    );
    assert_eq!(shown["files"].as_array().unwrap().len(), 2);

    let adding = json!({"kind":"item","of":"skill","id":"ann/skills/tidy","scope":"project"});
    let (status, done) = service.change("POST", adding.clone()).await;
    assert_eq!((status, &done["key"]), (200, &json!("tidy")), "{done}");
    let root = project.join(".opencode/skills");
    let script = root.join("tidy/scripts/run.sh");
    assert_eq!(
        fs::read_to_string(root.join("tidy/SKILL.md")).unwrap(),
        TIDY
    );
    assert_eq!(
        fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let shown = service.get("/item?kind=skill&id=ann/skills/tidy").await;
    assert_eq!(shown["installed"], "project");
    let row = async || {
        let all = service.get("/installed").await;
        let mut all = all["skills"].as_array().unwrap().iter();
        all.find(|own| own["key"] == "tidy").cloned()
    };
    let own = row().await.unwrap();
    assert_eq!(
        (&own["origin"], &own["on"], &own["update"]),
        (&json!("library"), &json!(true), &json!(false))
    );
    assert_eq!(own["description"], "Tidies Rust code");

    let target = json!({"kind":"skill","key":"tidy","scope":"project"});
    let mut off = target.clone();
    off["on"] = json!(false);
    assert_eq!(service.change("PATCH", off.clone()).await.0, 200);
    assert_eq!(row().await.unwrap()["on"], false);
    assert!(!root.join("tidy").exists());
    off["on"] = json!(true);
    assert_eq!(service.change("PATCH", off).await.0, 200);

    // What the user wrote is not lost without a word.
    fs::write(
        root.join("tidy/SKILL.md"),
        "---\nname: tidy\ndescription: Mine\n---\nMine",
    )
    .unwrap();
    let (status, refused) = service.change("DELETE", target.clone()).await;
    assert_eq!((status, &refused["reason"]), (409, &json!("changed")));
    let (status, refused) = service.change("POST", adding.clone()).await;
    assert_eq!((status, &refused["reason"]), (409, &json!("changed")));
    let mut forced = adding.clone();
    forced["force"] = json!(true);
    assert_eq!(service.change("POST", forced).await.0, 200);
    assert_eq!(
        fs::read_to_string(root.join("tidy/SKILL.md")).unwrap(),
        TIDY
    );
    assert_eq!(service.change("DELETE", target).await.0, 200);
    assert!(row().await.is_none());
    // Nothing of it stays in the project.
    assert!(!project.join(".opencode").exists());

    // One of the user has the name, and one of the library goes out of its folder.
    fs::create_dir_all(root.join("tidy")).unwrap();
    fs::write(root.join("tidy/SKILL.md"), TIDY).unwrap();
    let (status, refused) = service.change("POST", adding).await;
    assert_eq!((status, &refused["reason"]), (409, &json!("taken")));
    let adding = json!({"kind":"item","of":"skill","id":"bob/kit/large","scope":"all"});
    let (status, refused) = service.change("POST", adding).await;
    assert_eq!((status, &refused["reason"]), (400, &json!("unsafe")));

    // A folder of the user is used where it is.
    let own = home.join("mine");
    fs::create_dir(&own).unwrap();
    let adding = json!({"kind":"skill","path":own,"scope":"all"});
    assert_eq!(
        service.change("POST", adding.clone()).await.1["reason"],
        "folder"
    );
    fs::write(
        own.join("SKILL.md"),
        "---\nname: mine\ndescription: M\n---\nM",
    )
    .unwrap();
    assert_eq!(service.change("POST", adding).await.0, 200);
    let target = json!({"kind":"skill","key":"mine","scope":"all"});
    assert_eq!(service.change("DELETE", target).await.0, 200);
    assert!(own.join("SKILL.md").is_file());
}

#[tokio::test]
async fn servers_keep_their_keys_out_of_the_configuration() {
    let port = source().await;
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let project = home.join("work");
    fs::create_dir(&project).unwrap();
    let config = home.join("config");
    fs::create_dir(&config).unwrap();
    let file = config.join("opencode.jsonc");
    let text = "{\n  // mine\n  \"policies\": [{\"action\":\"mcp.use\",\"resource\":\"closed\",\"effect\":\"deny\"}]\n}\n";
    fs::write(&file, text).unwrap();
    let service = Service::open(&home, &project, port);
    let mut adding = json!({"kind":"item","of":"mcp","id":"desk","scope":"all"});
    let (status, refused) = service.change("POST", adding.clone()).await;
    assert_eq!((status, &refused["reason"]), (400, &json!("needs")));
    adding["values"] = json!({"Authorization":"top-secret"});
    let (status, done) = service.change("POST", adding).await;
    assert_eq!((status, &done["key"]), (200, &json!("desk")), "{done}");
    let written = fs::read_to_string(&file).unwrap();
    assert!(
        written.contains("// mine") && written.contains("Bearer {file:"),
        "{written}"
    );
    assert!(!written.contains("top-secret"));
    let kept = config.join(".arccode-library");
    let secrets = fs::read_dir(&kept).unwrap().next().unwrap().unwrap().path();
    let secret = secrets.join("0");
    assert_eq!(fs::read_to_string(&secret).unwrap(), "top-secret");
    assert_eq!(
        fs::metadata(&secret).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&secrets).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let row = async |key: &str| {
        let all = service.get("/installed").await;
        let mut all = all["servers"].as_array().unwrap().iter();
        all.find(|own| own["key"] == key).cloned()
    };
    let own = row("desk").await.unwrap();
    assert_eq!(
        (&own["on"], &own["item"]["name"]),
        (&json!(true), &json!("Desk"))
    );
    assert!(own["live"]["status"]["status"].is_string(), "{own}");
    let mut target = json!({"kind":"mcp","key":"desk","scope":"all","on":false});
    assert_eq!(service.change("PATCH", target.clone()).await.0, 200);
    let own = row("desk").await.unwrap();
    assert_eq!(
        (&own["on"], &own["live"]["status"]["status"]),
        (&json!(false), &json!("disabled"))
    );
    target.as_object_mut().unwrap().remove("on");
    assert_eq!(service.change("DELETE", target).await.0, 200);
    assert!(row("desk").await.is_none() && !secrets.exists());
    let written = fs::read_to_string(&file).unwrap();
    assert!(
        written.contains("// mine") && !written.contains("\"mcp\""),
        "{written}"
    );

    let add = |name: &str, url: &str| json!({"kind":"mcp","name":name,"url":url,"scope":"project"});
    let local = format!("http://127.0.0.1:{port}/own");
    for (name, url, reason) in [
        ("mine", "http://example.com", "url"),
        ("mine", "https://me:pass@example.com", "url"),
        ("a b", &*local, "name"),
        ("closed", &*local, "blocked"),
    ] {
        let (status, refused) = service.change("POST", add(name, url)).await;
        assert_eq!(
            (status, &refused["reason"]),
            (400, &json!(reason)),
            "{refused}"
        );
    }
    assert_eq!(service.change("POST", add("mine", &local)).await.0, 200);
    assert_eq!(
        service.change("POST", add("mine", &local)).await.1["reason"],
        "taken"
    );
    assert_eq!(row("mine").await.unwrap()["scope"], "project");
    assert!(project.join(".opencode/opencode.jsonc").is_file());
}

#[tokio::test]
async fn a_plugin_brings_its_parts_and_no_rights() {
    let port = source().await;
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let project = home.join("work");
    fs::create_dir(&project).unwrap();
    let config = home.join("config");
    fs::create_dir(&config).unwrap();
    let service = Service::open(&home, &project, port);
    let api = async |path: &str| {
        let base = service.base.replace("/api/experimental/library", path);
        let address = format!("{base}?location[directory]={}", service.project);
        let request = service.http.get(address);
        let reply = request.basic_auth("opencode", Some(PASSWORD)).send().await;
        reply.unwrap().json::<Value>().await.unwrap()["data"].clone()
    };
    let has = |list: &Value, field: &str, own: &str| {
        let mut list = list.as_array().unwrap().iter();
        list.any(|one| one[field] == own)
    };

    let shown = service.get("/item?kind=plugin&id=kit").await;
    let plugin = &shown["plugin"];
    assert_eq!(plugin["parts"]["skills"], json!(["sort"]));
    assert_eq!(plugin["needs"][0]["name"], "SHELF_KEY");
    let mut adding = json!({"kind":"item","of":"plugin","id":"kit","scope":"all"});
    let (status, refused) = service.change("POST", adding.clone()).await;
    assert_eq!((status, &refused["reason"]), (400, &json!("needs")));
    adding["values"] = json!({"SHELF_KEY":"top-secret"});
    let (status, done) = service.change("POST", adding).await;
    assert_eq!((status, &done["key"]), (200, &json!("kit")), "{done}");

    let folder = config.join("library/kit");
    let skills = api("/api/skill").await;
    let sort = skills.as_array().unwrap().iter();
    let sort = sort
        .into_iter()
        .find(|own| own["id"] == "kit:sort")
        .unwrap();
    let script = format!("{}/sort.sh", folder.display());
    assert!(sort["content"].as_str().unwrap().contains(&script));
    assert!(has(&api("/api/command").await, "name", "kit:go"));
    let agents = api("/api/agent").await;
    let look = agents.as_array().unwrap().iter();
    let look = look
        .into_iter()
        .find(|own| own["id"] == "kit:look")
        .unwrap();
    let rules = look["permissions"].as_array().unwrap();
    let last = |action: &str| rules.iter().rev().find(|own| own["action"] == action);
    assert_eq!(last("shell").unwrap()["effect"], "deny");
    let open = json!({"action":"*","resource":"*","effect":"allow"});
    assert_ne!(rules.last(), Some(&open));
    let written = fs::read_to_string(folder.join(".arccode-plugin.json")).unwrap();
    assert!(written.contains("{file:") && !written.contains("top-secret"));

    let all = service.get("/installed").await;
    assert_eq!(all["plugins"][0]["servers"], json!(["shelf"]));
    assert!(!has(&all["skills"], "key", "kit:sort"));
    let shelf = all["servers"].as_array().unwrap().iter();
    let shelf = shelf.into_iter().find(|own| own["key"] == "shelf").unwrap();
    assert_eq!(
        (&shelf["origin"], &shelf["plugin"]),
        (&json!("plugin"), &json!("kit"))
    );

    let mut target = json!({"kind":"plugin","key":"kit","scope":"all","on":false});
    assert_eq!(service.change("PATCH", target.clone()).await.0, 200);
    assert!(!has(&api("/api/skill").await, "id", "kit:sort"));
    assert_eq!(service.get("/installed").await["servers"], json!([]));
    target["on"] = json!(true);
    assert_eq!(service.change("PATCH", target.clone()).await.0, 200);
    assert!(has(&api("/api/skill").await, "id", "kit:sort"));
    target.as_object_mut().unwrap().remove("on");
    let (status, done) = service.change("DELETE", target).await;
    assert_eq!(status, 200, "{done}");
    assert!(!config.join("library").exists());
    let secrets = fs::read_dir(config.join(".arccode-library")).unwrap();
    assert_eq!(secrets.count(), 0);
    assert!(!has(&api("/api/command").await, "name", "kit:go"));
    assert!(!project.join("ran").exists());
}
