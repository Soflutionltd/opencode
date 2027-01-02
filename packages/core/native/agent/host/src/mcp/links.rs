//! The accounts the user connects connectors with, which ArcCode keeps itself. One connector can have
//! several: a folder gets the one made for it, and a client's folder never gets another one.
use super::{Config, Desk, Launch, Protocol, Refused, Settings, offered, shield::Shield};
use crate::cage;
use arccode_settings::store;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

/// Beside the choices of the user, which no tool can read or change.
pub const FILE: &str = "connections.json";
/// What the accounts offered, one file for each.
pub(super) const FOLDER: &str = "connections";
pub(super) const SERVICE: &str = "ArcCode connections";
pub(super) const START: &str = "${secret:";
pub const MEMORY: &str = "MemoryPilot";
/// What encrypts the secrets of the notes, in the keychain.
const KEY: &str = "memory/KEY";
const OWN: &str = "memory";
const IDLE: f64 = 10.0;

/// What the user decided about a tool, whatever the conversation accepts. Without it, the mode of the
/// conversation decides.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    Allow,
    Ask,
    /// Agents do not see it.
    Block,
}

pub type Choices = BTreeMap<String, Choice>;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Book {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub clients: Vec<Client>,
    /// What agents may do with the tools of a connector, whichever account they use.
    #[serde(default)]
    pub tools: BTreeMap<String, Choices>,
    /// Whether the memory of ArcCode itself is offered.
    #[serde(default)]
    memory: bool,
}

/// Whose folders only get what was made for them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Client {
    pub name: String,
    pub folders: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Account {
    pub id: String,
    /// What it connects to, such as "supabase".
    pub connector: String,
    /// Whose account it is, as the user says it.
    pub label: String,
    #[serde(default)]
    pub about: String,
    pub server: Config,
    /// For every folder that is not of a client.
    #[serde(default)]
    pub everywhere: bool,
    /// For clients too: a tool that opens no account.
    #[serde(default)]
    pub shared: bool,
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// The only tools offered, when some are named.
    #[serde(default)]
    pub only: Vec<String>,
    /// Whether only the tools that say they change nothing are offered.
    #[serde(default)]
    pub read_only: bool,
    /// What models cannot choose, such as the project of a client.
    #[serde(default)]
    pub fixed: Map<String, Value>,
    /// Minutes without a call before it stops. It starts again by itself. Zero keeps it.
    idle: Option<f64>,
    #[serde(default)]
    shield: Shield,
}

/// What ties a server to an account.
#[derive(Clone)]
pub struct Link {
    pub id: String,
    /// What it connects to, which its sign-in is kept under whatever a folder calls it.
    pub connector: String,
    pub label: String,
    about: String,
    pub only: Vec<String>,
    pub read_only: bool,
    pub choices: Choices,
    pub fixed: Map<String, Value>,
    pub idle: Option<Duration>,
    pub shield: Shield,
    /// Where it runs, and what it offered is kept.
    pub place: PathBuf,
}

/// Whether a tool says that it changes nothing.
pub(super) fn reads(tool: &Value) -> bool {
    tool["annotations"]["readOnlyHint"] == true
}

impl Link {
    /// What models are told about it.
    pub fn about(&self) -> String {
        match &*self.about {
            "" => format!("Account: {}.", self.label),
            about => format!("{about} Account: {}.", self.label),
        }
    }

    pub fn offers(&self, tool: &Value) -> bool {
        let named = self.only.is_empty() || self.only.iter().any(|own| tool["name"] == **own);
        let blocked = tool["name"]
            .as_str()
            .and_then(|name| self.choices.get(name));
        named && blocked != Some(&Choice::Block) && (!self.read_only || reads(tool))
    }

    /// What a call is sent, or why it goes to something else than this account is for.
    pub fn given(&self, input: &Value, fixed: &[String]) -> Result<Value, String> {
        let mut input = input.clone();
        for name in fixed {
            let own = &self.fixed[name];
            if input.get(name).is_some_and(|given| given != own) {
                return Err(format!(
                    "This project only works with {name} {own} of the account \"{}\". Nothing was sent.",
                    self.label
                ));
            }
            if let Some(input) = input.as_object_mut() {
                input.insert(name.clone(), own.clone());
            }
        }
        Ok(input)
    }

    /// The secrets a value names, in its place.
    pub fn reveal(&self, value: &str) -> Result<String, String> {
        let (mut shown, mut rest) = (String::new(), value);
        while let Some((before, after)) = rest.split_once(START) {
            let (name, after) = after.split_once('}').ok_or("A secret has no end")?;
            // One account never reads what belongs to another.
            let own = name.strip_prefix(&*self.id);
            if own.is_none_or(|own| !own.starts_with('/')) || !named(&name.replace('/', "-")) {
                return Err("A connection names the secret of another one".into());
            }
            shown += before;
            shown += &secret(name)?;
            rest = after;
        }
        Ok(shown + rest)
    }
}

impl Link {
    /// The variables of its program, or the headers of its address, with the secrets they name.
    pub fn values(&self, config: &Config) -> Result<HashMap<String, String>, String> {
        let given = match config {
            Config::Local { environment, .. } => environment.clone().into_iter().collect(),
            Config::Remote { headers, .. } => headers.clone(),
        };
        let given = given.into_iter();
        let known = given.map(|(name, value)| Ok((name, self.reveal(&value)?)));
        let mut known = known.collect::<Result<HashMap<_, _>, String>>()?;
        if self.id == OWN {
            // Without a key the notes still work, only their secrets do not.
            match key() {
                Ok(key) => drop(known.insert("ARCCODE_MEMORY_KEY".into(), key)),
                Err(reason) => eprintln!("ArcCode keeps no secret in its memory: {reason}"),
            }
        }
        Ok(known)
    }

    /// How its program starts: beside the project, where no checkout can change what runs, and without
    /// what this service was started with.
    pub fn launch(
        &self,
        home: &Path,
        command: &[String],
        values: HashMap<String, String>,
        protocol: Protocol,
        desk: Arc<Desk>,
    ) -> Result<Launch, Refused> {
        offered::prepare(&self.place)
            .map_err(|_| Refused::Failed("Its private folder cannot be made".into()))?;
        let place = self.place.canonicalize();
        let place = place.map_err(|_| Refused::Failed("Its private folder is gone".into()))?;
        let mut environment = BTreeMap::new();
        for name in ["USER", "LOGNAME", "LANG", "LC_ALL", "TMPDIR", "SHELL"] {
            if let Ok(value) = std::env::var(name) {
                environment.insert(name.to_owned(), value);
            }
        }
        environment.insert("HOME".into(), home.to_string_lossy().into_owned());
        let path = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
        environment.insert("PATH".into(), path.into());
        environment.extend(values);
        let mut words = self
            .shield
            .around(home, &place, command, &environment)
            .ok_or_else(|| Refused::Missing("This computer cannot hold back its program".into()))?;
        words.extend_from_slice(command);
        let mut words = words.into_iter();
        let program = words.next();
        Ok(Launch {
            isolated: true,
            program: program.ok_or_else(|| Refused::Missing("It has no program".into()))?,
            arguments: words.collect(),
            directory: place,
            environment,
            protocol,
            desk,
        })
    }
}

/// A secret of the macOS keychain. The system's own program reads it, as it is the one that wrote it.
/// It is kept in base64, which comes back as it was given.
pub(super) fn secret(name: &str) -> Result<String, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let missing = || format!("The secret {name} is not in the keychain");
    let mut command = Command::new("/usr/bin/security");
    command.args(["find-generic-password", "-s", SERVICE, "-a", name, "-w"]);
    command.args(std::env::var_os("ARCCODE_KEYCHAIN"));
    let found = command.stdin(Stdio::null()).stderr(Stdio::null()).output();
    let found = found.map_err(|_| "The keychain cannot be read")?;
    let text = String::from_utf8(found.stdout).map_err(|_| missing())?;
    if !found.status.success() {
        return Err(missing());
    }
    let bytes = STANDARD.decode(text.trim()).map_err(|_| missing())?;
    String::from_utf8(bytes).map_err(|_| missing())
}

/// What the keychain's program answers when it has no such secret.
const ABSENT: i32 = 44;

/// Whether the keychain has a secret of this name, which one that cannot be read does not tell.
pub(super) fn held(name: &str) -> Result<bool, String> {
    let mut command = Command::new("/usr/bin/security");
    command.args(["find-generic-password", "-s", SERVICE, "-a", name]);
    command.args(std::env::var_os("ARCCODE_KEYCHAIN"));
    let found = command.stdin(Stdio::null()).output();
    match found.map(|found| found.status.code()) {
        Ok(Some(0)) => Ok(true),
        Ok(Some(ABSENT)) => Ok(false),
        _ => Err("The keychain cannot be read".into()),
    }
}

/// Puts a secret in the keychain. One that is there is only replaced when told to.
pub(super) fn hide(name: &str, value: &str, replace: bool) -> Result<(), String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::io::Write;
    let unusable = |_| "The keychain cannot be used".to_owned();
    // Through its input, since other programs can read the words of a command.
    let mut command = Command::new("/usr/bin/security");
    let command = command.arg("-i").stdin(Stdio::piped());
    let command = command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = command.spawn().map_err(unusable)?;
    let place = std::env::var("ARCCODE_KEYCHAIN").unwrap_or_default();
    let (again, text) = (if replace { "-U " } else { "" }, STANDARD.encode(value));
    let line = format!(
        "add-generic-password {again}-s \"{SERVICE}\" -a \"{name}\" -w \"{text}\" {place}\n"
    );
    if let Some(mut input) = child.stdin.take() {
        input.write_all(line.as_bytes()).map_err(unusable)?;
    }
    child.wait().map_err(unusable)?;
    Ok(())
}

/// Takes a secret out of the keychain.
pub(super) fn forget(name: &str) {
    let mut command = Command::new("/usr/bin/security");
    command.args(["delete-generic-password", "-s", SERVICE, "-a", name]);
    command.args(std::env::var_os("ARCCODE_KEYCHAIN"));
    let gone = command.output().map(|done| done.status.code());
    if !matches!(gone, Ok(Some(0 | ABSENT))) {
        eprintln!("ArcCode could not remove a secret it no longer needs");
    }
}

/// The key of the memory, made the first time. One that exists is never replaced.
fn key() -> Result<String, String> {
    if let Ok(found) = secret(KEY) {
        return Ok(found);
    }
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "No random key")?;
    let text = bytes.iter().map(|own| format!("{own:02x}"));
    hide(KEY, &text.collect::<String>(), false)?;
    // Another window may have been first: what the keychain holds is the key.
    secret(KEY)
}

pub(super) fn named(name: &str) -> bool {
    let known = |own: u8| own.is_ascii_alphanumeric() || matches!(own, b'-' | b'_');
    !name.is_empty() && name.len() <= 128 && name.bytes().all(known)
}

/// A label as a part of a name.
pub(super) fn plain(label: &str) -> String {
    let words = label.split(|own: char| !own.is_ascii_alphanumeric());
    let words = words.filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join("-").to_lowercase()
}

/// The folder, and the same one in the main checkout when it is in another of its checkouts.
pub(super) fn places(project: &Path) -> Vec<PathBuf> {
    let Ok(project) = project.canonicalize() else {
        return vec![];
    };
    let mut found = vec![project.clone()];
    let root = project.ancestors().find(|own| own.join(".git").exists());
    if let Some(root) = root {
        for common in cage::repository(root) {
            if let (Some(main), Ok(inner)) = (common.parent(), project.strip_prefix(root)) {
                found.push(main.join(inner));
            }
        }
    }
    found
}

/// How close a folder is to one of these, when it is inside.
pub(super) fn within(places: &[PathBuf], folders: &[PathBuf]) -> Option<usize> {
    let known = folders.iter().filter(|own| own.is_absolute());
    let known = known.filter_map(|own| own.canonicalize().ok());
    let inside = known.filter(|own| places.iter().any(|place| place.starts_with(own)));
    inside.map(|own| own.components().count()).max()
}

pub(super) fn checked(book: &Book) -> Result<(), String> {
    let mut known = HashMap::new();
    for account in &book.accounts {
        let id = &account.id;
        if !named(id) || !named(&account.connector) || plain(&account.label).is_empty() {
            return Err(format!("the connection {id:?} has no usable name"));
        }
        if id == OWN || matches!(&*account.connector, "opaque" | "discovery") {
            return Err(format!("{id} has a reserved name"));
        }
        if known.insert(id, ()).is_some() {
            return Err(format!("two connections are called {id}"));
        }
        match &account.server {
            Config::Local { command, cwd, .. } => {
                let program = command.first().map(Path::new);
                if program.is_none_or(|own| !own.is_absolute()) || cwd.is_some() {
                    return Err(format!("{id} needs the whole path of its program"));
                }
            }
            Config::Remote { url, .. } => {
                let url = url::Url::parse(url).map_err(|_| format!("{id} has a wrong address"))?;
                let near = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
                let bare = url.username().is_empty() && url.password().is_none();
                if !(url.scheme() == "https" || url.scheme() == "http" && near) || !bare {
                    return Err(format!("{id} needs an https address without a password"));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn read(folder: &Path) -> Result<Book, String> {
    let text = match fs::read_to_string(folder.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Book::default()),
        Err(error) => return Err(error.to_string()),
    };
    let book = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    checked(&book)?;
    Ok(book)
}

/// Whether the file can be used as it is now.
pub fn readable(file: &Path) -> bool {
    file.parent().is_some_and(|folder| read(folder).is_ok())
}

/// How deep the folder of the client is that these are in.
fn client(book: &Book, places: &[PathBuf]) -> Option<usize> {
    let folders = book.clients.iter().map(|own| within(places, &own.folders));
    folders.flatten().max()
}

/// The program of the memory, beside the other programs of the application.
fn memory() -> Option<PathBuf> {
    let helper = std::env::var_os("ARCCODE_EMBEDDER").map(PathBuf::from)?;
    Some(helper.with_file_name("MemoryPilot")).filter(|own| own.is_absolute() && own.is_file())
}

/// The notes of a folder, and for a folder of the user those of every project.
fn remember(
    program: &Path,
    root: &Path,
    places: &[PathBuf],
    alone: bool,
) -> Option<(Config, Link)> {
    let home = store::folder(root, places.last()?).join("notes");
    offered::prepare(&home).ok()?;
    let text = |path: &Path| path.to_str().map(str::to_owned);
    let mut environment = BTreeMap::from([
        ("HOME".to_owned(), text(&home)?),
        ("MEMORYPILOT_HOME".to_owned(), text(&home)?),
        (
            "MEMORYPILOT_DB".to_owned(),
            text(&home.join("notes.sqlite"))?,
        ),
        ("MEMORYPILOT_RELAY".to_owned(), "off".to_owned()),
        ("MEMORYPILOT_AUTO_UPDATE".to_owned(), "0".to_owned()),
    ]);
    if !alone {
        let common = root.join("notes");
        offered::prepare(&common).ok()?;
        let common = text(&common.join("notes.sqlite"))?;
        environment.insert("MEMORYPILOT_COMMON".to_owned(), common);
    }
    let config = Config::Local {
        command: vec![text(program)?],
        cwd: None,
        environment,
        disabled: false,
        codemode: None,
        timeout: Default::default(),
        protocol: Some(Protocol::Legacy),
    };
    let link = Link {
        id: OWN.into(),
        label: if alone {
            "this client only"
        } else {
            "this project"
        }
        .into(),
        about:
            "What was saved about the user and the project: decisions, preferences, identifiers."
                .into(),
        connector: MEMORY.into(),
        only: vec![],
        read_only: false,
        choices: Choices::new(),
        fixed: Map::new(),
        idle: Some(Duration::from_secs(600)),
        // It is a part of ArcCode, and its notes are where nothing else may look.
        shield: Shield::open(),
        place: home,
    };
    Some((config, link))
}

/// The accounts of a folder, by the name their server takes there.
fn select(book: Book, places: &[PathBuf]) -> Result<Vec<(String, Account)>, String> {
    let client = client(&book, places);
    let mut chosen = BTreeMap::<String, (usize, Vec<Account>)>::new();
    for account in book.accounts {
        let own = within(places, &account.folders);
        // What was given to a folder above the client's is not the client's.
        let own = own.filter(|own| client.is_none_or(|depth| *own >= depth));
        let open = account.shared || (account.everywhere && client.is_none());
        let Some(rank) = own.or(open.then_some(0)) else {
            continue;
        };
        let (best, kept) = chosen.entry(account.connector.clone()).or_default();
        if kept.is_empty() || rank > *best {
            (*best, *kept) = (rank, vec![account]);
        } else if rank == *best {
            kept.push(account);
        }
    }
    let mut found = BTreeMap::new();
    for (connector, (_, accounts)) in chosen {
        // Nothing picks one of several for the model: each says whose it is.
        let alone = accounts.len() == 1;
        for account in accounts {
            let name = match alone {
                true => connector.clone(),
                false => format!("{connector}-{}", plain(&account.label)),
            };
            if found.contains_key(&name) {
                return Err(format!("two accounts of a folder are called {name}"));
            }
            found.insert(name, account);
        }
    }
    Ok(found.into_iter().collect())
}

impl Settings {
    /// Adds the accounts of this folder. Without a readable list there are none, rather than wrong ones.
    pub(crate) fn link(&mut self, project: &Path, folder: &Path) {
        let places = places(project);
        let book = read(folder).inspect(|book| {
            let alone = client(book, &places).is_some();
            let program = memory().filter(|_| book.memory);
            let own = program.and_then(|program| remember(&program, folder, &places, alone));
            if let Some((config, link)) = own {
                self.servers.insert(MEMORY.into(), config);
                self.links.insert(MEMORY.into(), link);
            }
        });
        let chosen = book.and_then(|mut book| {
            let tools = std::mem::take(&mut book.tools);
            Ok((select(book, &places)?, tools))
        });
        let (chosen, tools) = match chosen {
            Ok(chosen) => chosen,
            Err(reason) => {
                eprintln!("ArcCode could not read its connections: {reason}");
                return;
            }
        };
        for (name, account) in chosen {
            let idle = Duration::try_from_secs_f64(account.idle.unwrap_or(IDLE) * 60.0);
            let link = Link {
                place: folder.join(FOLDER).join(&account.id),
                choices: tools.get(&account.connector).cloned().unwrap_or_default(),
                id: account.id,
                connector: account.connector,
                label: account.label,
                about: account.about,
                only: account.only,
                read_only: account.read_only,
                fixed: account.fixed,
                idle: idle.ok().filter(|idle| !idle.is_zero()),
                shield: account.shield,
            };
            self.servers.insert(name.clone(), account.server);
            self.links.insert(name, link);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(book: &Value, project: &Path) -> Vec<(String, String)> {
        let book = serde_json::from_value(book.clone()).unwrap();
        let found = select(book, &places(project)).unwrap();
        let found = found.into_iter().map(|(name, own)| (name, own.id));
        found.collect()
    }

    fn pair(name: &str, id: &str) -> (String, String) {
        (name.into(), id.into())
    }

    #[test]
    fn a_folder_gets_its_own_account_and_a_client_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        for name in ["mine/shop/app", "clients/one/site", "clients/two"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let server = json!({"type":"remote","url":"https://example.org/mcp"});
        let account = |id: &str, connector: &str, more: Value| {
            let mut own = json!({"id":id,"connector":connector,"label":id,"server":server});
            let more = more.as_object().unwrap().clone();
            own.as_object_mut().unwrap().extend(more);
            own
        };
        let book = json!({
            "accounts":[
                account("base", "supabase", json!({"everywhere":true})),
                account("shop", "supabase", json!({"folders":[root.join("mine/shop")]})),
                account("one", "supabase", json!({"folders":[root.join("clients/one")]})),
                account("above", "stripe", json!({"folders":[root.join("clients")]})),
                account("docs", "docs", json!({"shared":true}))],
            "clients":[{"name":"One","folders":[root.join("clients/one")]},
                {"name":"Two","folders":[root.join("clients/two")]}]});
        let docs = pair("docs", "docs");
        let at = |place: &str| names(&book, &root.join(place));
        assert_eq!(at("mine"), [docs.clone(), pair("supabase", "base")]);
        assert_eq!(
            at("mine/shop/app"),
            [docs.clone(), pair("supabase", "shop")]
        );
        assert_eq!(
            at("clients/one/site"),
            [docs.clone(), pair("supabase", "one")]
        );
        // No account of its own, so none at all.
        assert_eq!(at("clients/two"), [docs]);
    }

    #[test]
    fn several_accounts_of_a_folder_say_whose_they_are() {
        let root = tempfile::tempdir().unwrap();
        let server = json!({"type":"remote","url":"https://example.org/mcp"});
        let account = |id: &str, label: &str| json!({"id":id,"connector":"stripe","label":label,"server":server,"folders":[root.path()]});
        let book = json!({"accounts":[account("a", "Shop (live)"), account("b", "Atelier")]});
        let found = [pair("stripe-atelier", "b"), pair("stripe-shop-live", "a")];
        assert_eq!(names(&book, root.path()), found);
        let book = json!({"accounts":[account("a", "Shop"), account("b", "shop")]});
        let book = serde_json::from_value(book).unwrap();
        assert!(select(book, &places(root.path())).is_err());
    }

    #[test]
    fn no_account_takes_the_place_of_the_memory() {
        let server = json!({"type":"remote","url":"https://example.org/mcp"});
        let book = |id: &str| json!({"accounts":[{"id":id,"connector":"notes","label":"Me","server":server}]});
        let checked = |id| checked(&serde_json::from_value(book(id)).unwrap());
        assert!(checked("notes").is_ok() && checked(OWN).is_err());
    }

    #[test]
    fn another_checkout_has_the_accounts_of_the_first() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (main, copy) = (root.join("client"), root.join("copies/work"));
        fs::create_dir_all(&main).unwrap();
        let git = |words: &[&str]| {
            let mut git = Command::new("git");
            git.current_dir(&main)
                .args(["-c", "user.name=a", "-c", "user.email=a@b.c"]);
            assert!(git.args(words).output().unwrap().status.success());
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "a"]);
        git(&["worktree", "add", "-q", copy.to_str().unwrap()]);
        let server = json!({"type":"remote","url":"https://example.org/mcp"});
        let book = json!({"clients":[{"name":"One","folders":[main]}],"accounts":[
            {"id":"own","connector":"supabase","label":"One","server":server,"folders":[main]},
            {"id":"base","connector":"supabase","label":"Me","server":server,"everywhere":true},
            {"id":"mail","connector":"mail","label":"Me","server":server,"everywhere":true}]});
        assert_eq!(names(&book, &copy), [pair("supabase", "own")]);
        // A folder that only says so is not one.
        let fake = root.join("fake");
        fs::create_dir(&fake).unwrap();
        fs::copy(copy.join(".git"), fake.join(".git")).unwrap();
        let found = [pair("mail", "mail"), pair("supabase", "base")];
        assert_eq!(names(&book, &fake), found);
    }

    #[test]
    fn a_client_never_has_the_notes_of_every_project() {
        let root = tempfile::tempdir().unwrap();
        let places = [root.path().canonicalize().unwrap()];
        for alone in [false, true] {
            let program = Path::new("/usr/bin/true");
            let (config, link) = remember(program, root.path(), &places, alone).unwrap();
            let Config::Local { environment, .. } = config else {
                panic!("a program");
            };
            assert_eq!(environment.contains_key("MEMORYPILOT_COMMON"), !alone);
            assert!(link.place.starts_with(root.path().join("folders")));
        }
    }

    fn link(fixed: Value) -> Link {
        Link {
            id: "shop".into(),
            connector: "shop".into(),
            label: "Shop".into(),
            about: String::new(),
            only: vec![],
            read_only: false,
            choices: Choices::new(),
            fixed: fixed.as_object().unwrap().clone(),
            idle: None,
            shield: Shield::default(),
            place: PathBuf::new(),
        }
    }

    #[test]
    fn what_is_fixed_cannot_be_chosen_by_a_model() {
        let link = link(json!({"project_id":"mine"}));
        let fixed = ["project_id".to_owned()];
        let given = link.given(&json!({"query":"select 1"}), &fixed).unwrap();
        assert_eq!(given, json!({"query":"select 1","project_id":"mine"}));
        assert!(link.given(&given, &fixed).is_ok());
        assert!(link.given(&json!({"project_id":"other"}), &fixed).is_err());
        // A tool without it is called as it is.
        assert_eq!(link.given(&json!({}), &[]).unwrap(), json!({}));
    }

    #[test]
    fn a_connection_only_names_its_own_secrets() {
        let link = link(json!({}));
        assert_eq!(link.reveal("plain $HOME").unwrap(), "plain $HOME");
        for wrong in [
            "${secret:other/KEY}",
            "${secret:shopping/KEY}",
            "${secret:shop/K",
        ] {
            assert!(link.reveal(wrong).is_err());
        }
    }

    #[test]
    fn a_list_with_an_unsafe_entry_is_refused_whole() {
        let root = tempfile::tempdir().unwrap();
        for server in [
            json!({"type":"remote","url":"http://example.org/mcp"}),
            json!({"type":"remote","url":"https://me:word@example.org/mcp"}),
            json!({"type":"local","command":["node"]}),
        ] {
            let book = json!({"accounts":[{"id":"a","connector":"a","label":"A","everywhere":true,"server":server}]});
            fs::write(root.path().join(FILE), book.to_string()).unwrap();
            let mut settings = Settings::default();
            settings.link(root.path(), root.path());
            assert!(settings.is_empty());
        }
    }
}
