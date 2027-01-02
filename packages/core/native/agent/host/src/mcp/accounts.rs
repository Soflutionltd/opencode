//! `tools.connections`: the accounts of the connectors, which an agent adds, places and signs in to for
//! the user, and the same for the settings. Each change is approved, a secret goes to the keychain and
//! nowhere else, and from a client's folder only the accounts of that client can be seen or changed.
use super::{
    Config, Phase, Server, known,
    links::{self, Book, Client},
    oauth::Target,
    offered,
};
use crate::{
    Reply, Shared,
    access::Wanted,
    automations::main,
    builtin::{Halt, approve},
    codemode::Item,
    connect, failure, inputs,
    interactive::Call,
    invalid, library, service,
    terminal::Scope,
    unavailable,
};
use axum::{
    Json,
    extract::{Path as Route, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const PREFIX: &str = "connections_";
/// The namespace of programs.
pub const NAME: &str = "connections";
/// What rules call every change of them.
pub const ACTION: &str = "connections";
pub const ABOUT: &str = "The accounts of your connectors. Use it to connect a service for the user, add another account of one, or say which projects use it.";
/// How long a new account may take to answer before it is told as still starting.
const PATIENCE: Duration = Duration::from_secs(25);
/// How much of a secret goes in one entry of the keychain, whose program reads short lines.
const PART: usize = 1_400;
/// What stands for a secret wherever a call is shown.
const HIDDEN: &str = "••••";
/// Where the programs of connectors are looked for, as when they start.
const PROGRAMS: [&str; 6] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
];

/// One change of the list at a time.
pub(super) static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Tool {
    name: &'static str,
    about: &'static str,
    input: Value,
    output: Value,
}

fn shape(needed: &[&str], fields: Value) -> Value {
    json!({"type":"object","required":needed,"properties":fields,"additionalProperties":false})
}

fn all() -> Vec<Tool> {
    let text = || json!({"type":"string"});
    let told = |about: &str| json!({"type":"string","minLength":1,"description":about});
    let flag = |about: &str| json!({"type":"boolean","description":about});
    let list = |of: Value| json!({"type":"array","items":of});
    let id = || told("From connections.list.");
    let values = json!({"type":"object","additionalProperties":{"type":"string"},
        "description":"Keys and tokens, by the name of the variable or header. Kept in the keychain and hidden from this conversation. Pass them straight from a vault, never write one in the code."});
    let scope = json!({"type":"string","enum":["project","client","everywhere"],
        "description":"Which folders use it. \"project\": the folder of this conversation, or `folders`. \"client\": all the folders of `client`, which then never get the user's other accounts. \"everywhere\": every project except those of clients. Defaults to the client of this folder, else to the project."});
    let client = told("Name of the client. A new one also needs `folders`.");
    let folders = json!({"type":"array","items":{"type":"string"},"description":"Absolute paths."});
    let only = json!({"type":"array","items":{"type":"string"},"description":"The only tools offered. Empty for all of them."});
    let fixed = json!({"type":"object","description":"Arguments models cannot choose, such as {\"project_id\":\"...\"}."});
    let reading = flag("Only offer the tools that say they change nothing.");
    let account = shape(
        &[
            "id",
            "connector",
            "label",
            "scope",
            "folders",
            "status",
            "tools",
        ],
        json!({"id":text(),"connector":text(),"label":text(),"about":text(),"address":text(),"program":text(),
            "scope":text(),"client":text(),"folders":list(text()),"readOnly":{"type":"boolean"},
            "signedInAs":text(),"keys":{"type":"array","items":text(),"description":"Names of the keys kept for it."},"status":{"type":"string","enum":["connected","needs_auth","failed","starting","disabled","unused"]},
            "error":text(),"tools":{"type":"integer"},"reads":{"type":"integer","description":"How many of them say they change nothing."}}),
    );
    let done = shape(
        &["account"],
        json!({"account":account,"url":{"type":"string","description":"Where the user signs in. Open it for them, then check connections.list."},"note":text()}),
    );
    vec![
        Tool {
            name: "list",
            about: "List the connected accounts this folder may know about, where each is used and whether it works.",
            input: shape(
                &[],
                json!({"connector":told("Only this one, such as \"supabase\".")}),
            ),
            output: shape(
                &["accounts", "clients"],
                json!({"accounts":list(account.clone()),"clients":list(shape(&["name","folders"],json!({"name":text(),"folders":list(text())})))}),
            ),
        },
        Tool {
            name: "find",
            about: "Find a service to connect, by name, and what it needs.",
            input: shape(&["query"], json!({"query":told("Such as \"supabase\".")})),
            output: shape(
                &["services"],
                json!({"services":list(shape(&["item","name","about","needs"],json!({"item":told("For connections.add."),"name":text(),"about":text(),"official":{"type":"boolean"},"address":text(),"command":list(text()),
                    "needs":list(shape(&["name"],json!({"name":text(),"about":text(),"secret":{"type":"boolean"}})))})))}),
            ),
        },
        Tool {
            name: "add",
            about: "Connect a service, or another account of one. Says where it comes from with `item` (connections.find), `url` or `command`; with none of them it is reached like the account of the same connector there already is. Returns a link when the user has to sign in. The user approves it. Its tools come with your next step.",
            input: shape(
                &["label"],
                json!({"label":told("Whose account it is, in the user's words, such as \"Atelier Martin\"."),
                    "connector":told("Short name of the service, such as \"supabase\"."),"item":told("Identifier from connections.find."),
                    "like":told("Account of the same service to reach it like, when there are several. From connections.list."),
                    "url":told("https address of a remote server."),"command":{"type":"array","items":{"type":"string"},"description":"Program of a local server and its arguments, without any secret."},
                    "about":told("What it is for, in one sentence."),"values":values,
                    "scope":scope,"client":client,"folders":folders,"readOnly":reading,"only":only,"fixed":fixed}),
            ),
            output: done.clone(),
        },
        Tool {
            name: "change",
            about: "Rename an account, change where it is used, what it may do or its keys. What is left out stays. Where it connects to never changes: add another one instead. The user approves it.",
            input: shape(
                &["id"],
                json!({"id":id(),"label":told("Whose account it is."),"about":text(),"values":values,"scope":scope,"client":client,
                    "folders":folders,"readOnly":reading,"only":only,"fixed":fixed}),
            ),
            output: done.clone(),
        },
        Tool {
            name: "remove",
            about: "Forget an account, with its keys and its sign-in. The user approves it.",
            input: shape(&["id"], json!({"id":id()})),
            output: shape(&["removed"], json!({"removed":text()})),
        },
        Tool {
            name: "sign_in",
            about: "Get the link the user signs in with, for an account that needs it or to change which one is used. The user approves it.",
            input: shape(&["id"], json!({"id":id()})),
            output: done,
        },
    ]
}

pub fn named(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|name| all().iter().any(|own| own.name == name))
}

/// Whether it only looks.
pub fn looks(id: &str) -> bool {
    matches!(id, "connections_list" | "connections_find")
}

/// Only for programs: what a direct call is given stays in the conversation.
pub fn items() -> Vec<Item> {
    let tools = all().into_iter().map(|own| Item {
        path: format!("{NAME}.{}", own.name),
        id: format!("{PREFIX}{}", own.name),
        description: own.about.into(),
        input: own.input,
        output: own.output,
        pinned: false,
        order: 0,
    });
    tools.collect()
}

/// What a call is shown with: the names of the secrets and not one of them.
pub fn masked(input: &Value) -> Value {
    const SHOWN: [&str; 16] = [
        "id",
        "label",
        "connector",
        "like",
        "item",
        "url",
        "command",
        "about",
        "values",
        "scope",
        "client",
        "folders",
        "readOnly",
        "only",
        "fixed",
        "query",
    ];
    if !input.is_object() && !input.is_null() {
        return json!(HIDDEN);
    }
    let mut shown = input.clone();
    // A key can be given under a name that is not known.
    for (name, value) in shown.as_object_mut().into_iter().flatten() {
        if !SHOWN.contains(&&**name) {
            *value = json!(HIDDEN);
        }
    }
    if let Some(values) = shown.get_mut("values") {
        *values = match values.as_object() {
            Some(own) => {
                let own = own.keys().map(|name| (name.clone(), json!(HIDDEN)));
                Value::Object(own.collect())
            }
            None => json!(HIDDEN),
        };
    }
    shown
}

/// What is wrong with a call. The reason repeats what was given, so it is made from what may be shown.
pub fn check(name: &str, given: &Value, wanted: &Value) -> Result<(), String> {
    if inputs::check(name, given, wanted, true).is_ok() {
        return Ok(());
    }
    inputs::check(name, &masked(given), wanted, true)?;
    Err("`values` needs the text of each key, by its name".into())
}

fn read<T: DeserializeOwned>(call: &Call) -> Result<T, Halt> {
    let tools = all();
    let own = tools
        .iter()
        .find(|own| call.name.strip_prefix(PREFIX) == Some(own.name));
    let own = own.ok_or_else(unavailable)?;
    let mut given = call.input.clone();
    if let Some(fields) = given.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    check(&call.name, &given, &own.input).map_err(Halt::Refused)?;
    // The reason of a wrong value could repeat it.
    T::deserialize(given).map_err(|_| Halt::Refused("Invalid tool input".into()))
}

pub(super) fn wrong(reason: impl Into<String>) -> Halt {
    Halt::Refused(reason.into())
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Reach {
    Project,
    Client,
    Everywhere,
}

/// What a caller says about an account. What a change leaves out stays.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Given {
    id: Option<String>,
    label: Option<String>,
    connector: Option<String>,
    /// The account it is reached like.
    like: Option<String>,
    item: Option<String>,
    url: Option<String>,
    command: Vec<String>,
    about: Option<String>,
    values: BTreeMap<String, String>,
    scope: Option<Reach>,
    client: Option<String>,
    folders: Option<Vec<PathBuf>>,
    read_only: Option<bool>,
    only: Option<Vec<String>>,
    fixed: Option<Map<String, Value>>,
}

/// Who asks, and from where.
struct Caller {
    /// The folder of the conversation, and the same one in the main checkout.
    places: Vec<PathBuf>,
    /// An agent, which stays within the client it works for.
    agent: bool,
    /// Whether the folder is a project of the user.
    project: bool,
}

impl Caller {
    fn new(host: &Shared, agent: bool) -> Self {
        Self {
            places: links::places(&host.feed.directory),
            agent,
            project: !host.project.starts_with("scratch-") && host.project != "global",
        }
    }

    /// The client an agent works for.
    fn client<'a>(&self, book: &'a Book) -> Option<&'a Client> {
        home(book, &self.places).filter(|_| self.agent)
    }
}

/// The client these folders are of, the closest one.
fn home<'a>(book: &'a Book, places: &[PathBuf]) -> Option<&'a Client> {
    let inside = book.clients.iter();
    let inside = inside.filter_map(|own| Some((links::within(places, &own.folders)?, own)));
    inside.max_by_key(|(depth, _)| *depth).map(|(_, own)| own)
}

fn inside(client: &Client, folder: &Path) -> bool {
    links::within(
        &[folder.canonicalize().unwrap_or(folder.into())],
        &client.folders,
    )
    .is_some()
}

/// The one client an account is made for, when it is for nobody else.
fn owner<'a>(book: &'a Book, account: &links::Account) -> Option<&'a Client> {
    if account.everywhere || account.shared || account.folders.is_empty() {
        return None;
    }
    let mut clients = book.clients.iter();
    clients.find(|client| account.folders.iter().all(|own| inside(client, own)))
}

/// What an agent in this folder may know of.
fn visible(book: &Book, account: &links::Account, caller: &Caller) -> bool {
    let Some(client) = caller.client(book) else {
        return true;
    };
    account.shared || account.folders.iter().any(|own| inside(client, own))
}

fn find<'a>(book: &'a Book, id: &str, caller: &Caller) -> Result<&'a links::Account, Halt> {
    let own = book.accounts.iter().find(|own| own.id == id);
    let own = own.filter(|own| visible(book, own, caller));
    own.ok_or_else(|| {
        wrong(format!(
            "No account is called {id:?}. Check connections.list."
        ))
    })
}

/// The same, when this caller may change it.
fn changeable<'a>(book: &'a Book, id: &str, caller: &Caller) -> Result<&'a links::Account, Halt> {
    let own = find(book, id, caller)?;
    if let Some(client) = caller.client(book)
        && owner(book, own).is_none_or(|own| own.name != client.name)
    {
        return Err(wrong(format!(
            "{id} is not only used by {}. It can only be changed from another folder.",
            client.name
        )));
    }
    Ok(own)
}

/// Where the list is, when ArcCode manages it.
pub(super) fn control(host: &Shared) -> Result<PathBuf, Halt> {
    let folder = host.access.control();
    let folder = folder.ok_or_else(|| wrong("Accounts are not managed here."))?;
    Ok(folder.to_owned())
}

pub(super) async fn apart<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Halt> + Send + 'static,
) -> Result<T, Halt> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| unavailable())?
}

pub(super) async fn book(folder: PathBuf) -> Result<Book, Halt> {
    apart(move || {
        links::read(&folder)
            .map_err(|reason| wrong(format!("The list of accounts cannot be read: {reason}")))
    })
    .await
}

/// Changes the list as it is now. What ArcCode does not know in it stays as it was written.
pub(super) fn rewrite(
    folder: &Path,
    change: impl FnOnce(&mut Map<String, Value>) -> Result<(), Halt>,
) -> Result<(), Halt> {
    let unread = |reason: String| wrong(format!("The list of accounts cannot be read: {reason}"));
    links::read(folder).map_err(unread)?;
    let file = folder.join(links::FILE);
    let mut text = match fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| unread(error.to_string()))?,
        Err(_) => Map::new(),
    };
    change(&mut text)?;
    let made = Value::Object(text);
    let next = Book::deserialize(&made).map_err(|error| wrong(error.to_string()))?;
    links::checked(&next).map_err(wrong)?;
    // Two accounts of a service that serve the same folder are told apart by their labels.
    for (at, own) in next.accounts.iter().enumerate() {
        let general = |own: &links::Account| own.everywhere || own.shared;
        let mut others = next.accounts[..at].iter();
        let same = others.find(|other| {
            other.connector == own.connector
                && links::plain(&other.label) == links::plain(&own.label)
                && (general(own) && general(other)
                    || own.folders.iter().any(|one| other.folders.contains(one)))
        });
        if let Some(other) = same {
            return Err(wrong(format!(
                "{} already has an account called {:?} there: {}. Change that one, or choose another label.",
                own.connector, own.label, other.id
            )));
        }
    }
    let text = serde_json::to_string_pretty(&made).map_err(|_| unavailable())?;
    service::replace(&file, &text).map_err(|_| wrong("The list of accounts cannot be written"))
}

fn rows<'a>(text: &'a mut Map<String, Value>, kind: &str) -> Result<&'a mut Vec<Value>, Halt> {
    let list = text.entry(kind).or_insert_with(|| json!([]));
    list.as_array_mut().ok_or_else(|| unavailable().into())
}

fn row<'a>(text: &'a mut Map<String, Value>, id: &str) -> Result<&'a mut Value, Halt> {
    let mut rows = rows(text, "accounts")?.iter_mut();
    let own = rows.find(|own| own["id"] == *id);
    own.ok_or_else(|| wrong(format!("The account {id} is gone")))
}

/// Keeps a secret, in several parts when it is long, and says how the list names it. It never takes the
/// place of another one, which still counts until the list is written. `kept` is what it added.
fn keep(id: &str, name: &str, value: &str, kept: &mut Vec<String>) -> Result<String, Halt> {
    let (mut named, mut rest) = (String::new(), value);
    while !rest.is_empty() {
        let end = rest.floor_char_boundary(PART);
        let (part, after) = rest.split_at(end);
        let more = (2..1000).map(|at| format!("{id}/{name}--{at}"));
        let mut names = std::iter::once(format!("{id}/{name}")).chain(more);
        let key = loop {
            let key = names.next().ok_or_else(unavailable)?;
            if !links::held(&key).map_err(wrong)? {
                break key;
            }
        };
        kept.push(key.clone());
        links::hide(&key, part, false).map_err(wrong)?;
        if links::secret(&key).ok().as_deref() != Some(part) {
            return Err(wrong("The keychain did not keep this secret"));
        }
        named = format!("{named}{}{key}}}", links::START);
        rest = after;
    }
    Ok(named)
}

/// The secrets of an account that its server names.
fn secrets(server: &Value, id: &str) -> Vec<String> {
    let places = ["environment", "headers"].into_iter();
    let values = places.filter_map(|place| server[place].as_object());
    let values = values.flat_map(Map::values).filter_map(Value::as_str);
    let named = values.flat_map(|own| own.split(links::START).skip(1));
    let named = named.filter_map(|own| own.split_once('}'));
    let own = named.filter(|(name, _)| {
        let rest = name.strip_prefix(id);
        rest.is_some_and(|rest| rest.starts_with('/'))
    });
    own.map(|(name, _)| name.to_owned()).collect()
}

fn place(server: &Value) -> &'static str {
    if server["type"] == "remote" {
        "headers"
    } else {
        "environment"
    }
}

/// What is written before the secrets of a server, such as `Bearer `, by the name of each.
fn prefixes(server: &Value) -> BTreeMap<String, String> {
    let values = server[place(server)].as_object().into_iter().flatten();
    let found = values.filter_map(|(name, value)| {
        let (before, _) = value.as_str()?.split_once(links::START)?;
        Some((name.clone(), before.to_owned()))
    });
    found.collect()
}

/// Puts what the user gave where its server reads it, after what goes before each.
fn fill(
    server: &mut Value,
    id: &str,
    values: &BTreeMap<String, String>,
    before: &BTreeMap<String, String>,
    kept: &mut Vec<String>,
) -> Result<(), Halt> {
    let place = place(server);
    if server[place].is_null() {
        server[place] = json!({});
    }
    for (name, value) in values {
        let known = |own: u8| own.is_ascii_alphanumeric() || matches!(own, b'-' | b'_');
        if name.is_empty() || name.len() > 64 || !name.bytes().all(known) {
            return Err(wrong(format!("{name:?} is not the name of a variable")));
        }
        if value.trim().is_empty() || value.contains(links::START) {
            return Err(wrong(format!("{name} has no usable value")));
        }
    }
    for (name, value) in values {
        let before = before.get(name).map_or("", String::as_str);
        // Some paste it with the word already.
        let value = value.trim();
        let value = value.strip_prefix(before).unwrap_or(value);
        server[place][name] = json!(format!("{before}{}", keep(id, name, value, kept)?));
    }
    Ok(())
}

/// The whole path of a program, which the list needs.
fn program(command: &[String]) -> Result<Vec<String>, Halt> {
    let (first, rest) = command.split_first().ok_or_else(invalid)?;
    let whole = match Path::new(first).is_absolute() {
        true => Some(first.clone()),
        false => {
            let places = PROGRAMS.iter().map(|own| Path::new(own).join(first));
            let mut there = places.filter(|own| !first.contains('/') && own.is_file());
            there.next().map(|own| own.to_string_lossy().into_owned())
        }
    };
    let whole = whole.ok_or_else(|| wrong(format!("{first} is not installed on this Mac")))?;
    Ok([&[whole], rest].concat())
}

/// How a new account is reached, and what it still needs.
struct Origin {
    connector: String,
    about: String,
    server: Value,
    needs: Vec<(String, String)>,
    /// What goes before some of them.
    before: BTreeMap<String, String>,
    /// What the account it is modelled on may use.
    shield: Value,
}

async fn origin(
    host: &Shared,
    folder: &Path,
    given: &Given,
    caller: &Caller,
) -> Result<Origin, Halt> {
    let sources = [
        given.item.is_some(),
        given.url.is_some(),
        !given.command.is_empty(),
    ];
    if sources.into_iter().filter(|own| *own).count() > 1 {
        return Err(wrong("Choose one of `item`, `url` and `command`"));
    }
    let mut made = Origin {
        connector: given.connector.clone().unwrap_or_default(),
        about: String::new(),
        server: Value::Null,
        needs: vec![],
        before: BTreeMap::new(),
        shield: Value::Null,
    };
    if let Some(url) = &given.url {
        made.server = json!({"type":"remote","url":url});
    } else if !given.command.is_empty() {
        made.server = json!({"type":"local","command":program(&given.command)?});
    } else if given.item.is_none() {
        let book = book(folder.to_owned()).await?;
        if let Some(id) = &given.like {
            made.connector = find(&book, id, caller)?.connector.clone();
        }
        let mut same = book.accounts.iter().filter(|own| {
            given.like.as_ref().is_none_or(|id| own.id == *id)
                && own.connector.eq_ignore_ascii_case(&made.connector)
                && visible(&book, own, caller)
        });
        if let Some(own) = same.next().map(|own| own.id.clone()) {
            let text = fs::read_to_string(folder.join(links::FILE)).map_err(|_| unavailable())?;
            let mut text = serde_json::from_str(&text).map_err(|_| unavailable())?;
            let own = row(&mut text, &own)?;
            let mut server = own["server"].take();
            let place = place(&server);
            made.before = prefixes(&server);
            // What is secret there belongs to that account.
            for (name, value) in server[place].as_object().into_iter().flatten() {
                if value.as_str().is_some_and(|own| own.contains(links::START)) {
                    made.needs.push((name.clone(), String::new()));
                }
            }
            if let Some(values) = server[place].as_object_mut() {
                values.retain(|name, _| !made.needs.iter().any(|(own, _)| own == name));
            }
            made.connector = own["connector"].as_str().unwrap_or_default().into();
            made.about = own["about"].as_str().unwrap_or_default().into();
            (made.server, made.shield) = (server, own["shield"].take());
        }
    }
    if made.server.is_null() {
        let wanted = given.item.as_deref().unwrap_or(&made.connector);
        let found = library::server(host, wanted).await?;
        let (item, server) = found.ok_or_else(|| {
            wrong(format!(
                "No service is called {wanted:?}. Look for it with connections.find, or give its `url` or `command`."
            ))
        })?;
        if made.connector.is_empty() {
            made.connector = links::plain(&server.name);
        }
        made.about = item.about;
        made.server = match &server.url {
            Some(url) => json!({"type":"remote","url":url}),
            None => json!({"type":"local","command":program(&server.command)?}),
        };
        let before = server.needs.iter();
        made.before = before
            .map(|own| (own.name.clone(), own.prefix.clone()))
            .collect();
        made.needs = server
            .needs
            .into_iter()
            .map(|own| (own.name, own.about))
            .collect();
    }
    made.connector = links::plain(&made.connector);
    if made.connector.is_empty() {
        return Err(wrong("Say which service it is with `connector`"));
    }
    let place = place(&made.server);
    if made.server[place].is_null() {
        made.server[place] = json!({});
    }
    Ok(made)
}

/// The folders an account is for, with the client to add to the list when it is a new one.
struct Placed {
    everywhere: bool,
    folders: Vec<PathBuf>,
    client: Option<(String, Vec<PathBuf>)>,
}

fn placed(book: &Book, given: &Given, caller: &Caller) -> Result<Placed, Halt> {
    // Said before anything else, which could tell of another client.
    let apart = |client: &Client| {
        wrong(format!(
            "This conversation works for {}. An account it adds stays in the folders of that client.",
            client.name
        ))
    };
    if let Some(client) = caller.client(book) {
        let named = given.client.as_deref().map(links::plain);
        if named.is_some_and(|name| name != links::plain(&client.name)) {
            return Err(apart(client));
        }
    }
    let mut folders = Vec::new();
    for own in given.folders.iter().flatten() {
        let whole = own.canonicalize().ok().filter(|_| own.is_absolute());
        let whole = whole.filter(|own| own.is_dir());
        folders.push(whole.ok_or_else(|| wrong(format!("{} is not a folder", own.display())))?);
    }
    let here = home(book, &caller.places);
    let reach = given.scope.unwrap_or(match (&given.client, here) {
        (Some(_), _) => Reach::Client,
        (None, Some(_)) if folders.is_empty() => Reach::Client,
        _ => Reach::Project,
    });
    let placed = match reach {
        Reach::Everywhere => Placed {
            everywhere: true,
            folders: vec![],
            client: None,
        },
        Reach::Project => {
            if folders.is_empty() {
                let own = caller.places.last().filter(|_| caller.project);
                folders.extend(own.cloned());
            }
            if folders.is_empty() {
                return Err(wrong(
                    "This conversation has no project. Say which `folders` use it, or choose \"everywhere\".",
                ));
            }
            Placed {
                everywhere: false,
                folders,
                client: None,
            }
        }
        Reach::Client => {
            let name = given.client.as_deref().map(str::trim);
            let same = |own: &&Client| {
                name.is_some_and(|name| links::plain(&own.name) == links::plain(name))
            };
            let known = match name {
                Some(_) => book.clients.iter().find(same),
                None => here,
            };
            match (known, name) {
                (Some(own), _) if folders.iter().any(|folder| !inside(own, folder)) => {
                    return Err(wrong(format!(
                        "These folders are not of {}, whose folders are {:?}",
                        own.name, own.folders
                    )));
                }
                (Some(own), _) => Placed {
                    everywhere: false,
                    folders: if folders.is_empty() {
                        own.folders.clone()
                    } else {
                        folders
                    },
                    client: None,
                },
                (None, Some(name)) if !folders.is_empty() && !links::plain(name).is_empty() => {
                    Placed {
                        everywhere: false,
                        folders: folders.clone(),
                        client: Some((name.to_owned(), folders)),
                    }
                }
                (None, _) => {
                    let known = book.clients.iter().map(|own| &*own.name);
                    return Err(wrong(format!(
                        "Say which client, and its `folders` when it is a new one. Known: {}",
                        known.collect::<Vec<_>>().join(", ")
                    )));
                }
            }
        }
    };
    if let Some(client) = caller.client(book) {
        let within = placed.folders.iter().all(|own| inside(client, own));
        if placed.everywhere || placed.client.is_some() || !within {
            return Err(apart(client));
        }
    }
    Ok(placed)
}

fn settle(row: &mut Value, given: &Given) {
    let trimmed = |own: &Option<String>| own.as_deref().map(|own| own.trim().to_owned());
    for (name, value) in [
        ("label", trimmed(&given.label).map(Value::from)),
        ("about", trimmed(&given.about).map(Value::from)),
        ("readOnly", given.read_only.map(Value::from)),
        ("only", given.only.clone().map(Value::from)),
        ("fixed", given.fixed.clone().map(Value::from)),
    ] {
        if let Some(value) = value {
            row[name] = value;
        }
    }
}

fn set(row: &mut Value, placed: &Placed) {
    row["everywhere"] = json!(placed.everywhere);
    row["folders"] = json!(placed.folders);
}

fn admit(text: &mut Map<String, Value>, placed: &Placed) -> Result<(), Halt> {
    if let Some((name, folders)) = &placed.client {
        rows(text, "clients")?.push(json!({"name":name,"folders":folders}));
    }
    Ok(())
}

/// What the user is asked about: what is done to whose account it is, what runs or is reached, and where it is used.
async fn ask(
    host: &Shared,
    (sid, mid, call): (&str, &str, &Call),
    mut about: Vec<String>,
) -> Result<(), Halt> {
    // The word comes first, so that a rule can refuse one of them and the windows can say it.
    let done = call.name.strip_prefix(PREFIX).unwrap_or_default();
    if let Some(first) = about.first_mut() {
        *first = format!("{done} {first}");
    }
    let metadata = json!({"input":masked(&call.input)});
    let wanted = Wanted {
        action: ACTION,
        resources: &about,
        save: &[],
        metadata: &metadata,
    };
    approve(host, sid, mid, call, &wanted).await
}

/// The words that are not an address, a program or a folder are known to the windows, which say them in
/// the language of the user.
fn told(
    connector: &str,
    label: &str,
    server: &Value,
    placed: Option<&Placed>,
    given: &Given,
) -> Vec<String> {
    let mut about = vec![format!("{connector}: {label}")];
    about.extend(server["url"].as_str().map(str::to_owned));
    let words = server["command"].as_array();
    let words = words.map(|own| own.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    about.extend(words.map(|own| own.join(" ")));
    let folders = placed.iter().flat_map(|own| &own.folders);
    about.extend(folders.map(|own| own.to_string_lossy().into_owned()));
    if let Some(placed) = placed {
        about.extend(placed.everywhere.then(|| "everywhere".to_owned()));
        let client = placed.client.as_ref();
        about.extend(client.map(|(name, _)| format!("client {name}")));
    }
    let reads = given.read_only.map(|own| match own {
        true => "read only".to_owned(),
        false => "read and write".to_owned(),
    });
    about.extend(reads);
    about.extend(given.only.as_ref().map(|own| match &own[..] {
        [] => "all tools".to_owned(),
        own => format!("tools {}", own.join(", ")),
    }));
    let fixed = given.fixed.iter().flatten();
    about.extend(fixed.map(|(name, value)| format!("always {name}: {value}")));
    about.extend(given.values.keys().map(|name| format!("key {name}")));
    about
}

/// Opens the folders again with the list as it is now.
pub(super) async fn renew(main: &Shared) {
    if main.renew_all(None).await.is_err() {
        eprintln!("ArcCode could not read every folder again after an account changed");
    }
}

/// A call of an agent, and who stands behind it. The settings are the user, who needs no approval.
type Asked<'a> = Option<(&'a str, &'a str, &'a Call)>;

async fn add(
    host: &Shared,
    caller: &Caller,
    given: Given,
    asked: Asked<'_>,
) -> Result<Value, Halt> {
    let (main, folder) = (main(host).await?, control(host)?);
    let origin = origin(host, &folder, &given, caller).await?;
    let label = given.label.as_deref().unwrap_or_default().trim().to_owned();
    if links::plain(&label).is_empty() {
        return Err(wrong("Say whose account it is with `label`"));
    }
    let missing = origin.needs.iter();
    let missing = missing.filter(|(name, _)| !given.values.contains_key(name));
    let missing = missing.map(|(name, about)| match &**about {
        "" => name.clone(),
        about => format!("{name} ({about})"),
    });
    let missing = missing.collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(wrong(format!(
            "{} needs these in `values`: {}",
            origin.connector,
            missing.join(", ")
        )));
    }
    let placed = placed(&book(folder.clone()).await?, &given, caller)?;
    if let Some((sid, mid, call)) = asked {
        let about = told(
            &origin.connector,
            &label,
            &origin.server,
            Some(&placed),
            &given,
        );
        ask(host, (sid, mid, call), about).await?;
    }
    let work = async move {
        let turn = TURN.lock().await;
        let id = apart(move || {
            let known = links::read(&folder).map_err(wrong)?;
            let base = format!("{}-{}", origin.connector, links::plain(&label));
            let more = (2..1000).map(|at| format!("{base}-{at}"));
            let mut names = std::iter::once(base.clone()).chain(more);
            // A folder left by another account would speak for this one.
            let free = |id: &String| {
                !known.accounts.iter().any(|own| own.id == *id)
                    && !folder.join(links::FOLDER).join(id).exists()
            };
            let id = names.find(free).ok_or_else(invalid)?;
            let mut row = json!({"id":id,"connector":origin.connector,"about":origin.about,"server":origin.server});
            settle(&mut row, &given);
            set(&mut row, &placed);
            if !origin.shield.is_null() {
                row["shield"] = origin.shield;
            }
            let mut kept = Vec::new();
            let filled = fill(&mut row["server"], &id, &given.values, &origin.before, &mut kept);
            let done = filled.and_then(|()| {
                rewrite(&folder, |text| {
                    admit(text, &placed)?;
                    rows(text, "accounts")?.push(row);
                    Ok(())
                })
            });
            if done.is_err() {
                kept.iter().for_each(|name| links::forget(name));
            }
            done.map(|()| id)
        })
        .await?;
        drop(turn);
        renew(&main).await;
        outcome(&main, &id).await
    };
    whole(work).await
}

async fn change(
    host: &Shared,
    caller: &Caller,
    given: Given,
    asked: Asked<'_>,
) -> Result<Value, Halt> {
    let (main, folder) = (main(host).await?, control(host)?);
    let id = given.id.clone().ok_or_else(invalid)?;
    let moves = given.scope.is_some() || given.client.is_some() || given.folders.is_some();
    let (placed, about) = {
        let book = book(folder.clone()).await?;
        let own = changeable(&book, &id, caller)?;
        let placed = match moves {
            true => Some(placed(&book, &given, caller)?),
            false => None,
        };
        // What was made for a client never serves anyone else because an agent said so.
        if let (Some(placed), Some(client), true) = (&placed, owner(&book, own), caller.agent)
            && (placed.everywhere || !placed.folders.iter().all(|own| inside(client, own)))
        {
            return Err(wrong(format!(
                "{id} is the account of {}. It is not used for anyone else: add another account instead.",
                client.name
            )));
        }
        let label = given.label.as_deref().unwrap_or(&own.label);
        let about = told(&own.connector, label, &Value::Null, placed.as_ref(), &given);
        (placed, about)
    };
    if let Some((sid, mid, call)) = asked {
        ask(host, (sid, mid, call), about).await?;
    }
    let work = async move {
        let turn = TURN.lock().await;
        let (key, renewed) = (id.clone(), !given.values.is_empty());
        let old = apart(move || {
            let (mut kept, mut old) = (Vec::new(), Vec::new());
            let done = rewrite(&folder, |text| {
                if let Some(placed) = &placed {
                    admit(text, placed)?;
                }
                let row = row(text, &id)?;
                settle(row, &given);
                if let Some(placed) = &placed {
                    set(row, placed);
                }
                let before = prefixes(&row["server"]);
                old = secrets(&row["server"], &id);
                fill(&mut row["server"], &id, &given.values, &before, &mut kept)?;
                let named = secrets(&row["server"], &id);
                old.retain(|name| !named.contains(name));
                if given.values.is_empty() {
                    return Ok(());
                }
                // With another key, only a real start tells whether it works.
                let known = folder.join(links::FOLDER).join(&id).join(offered::FILE);
                match fs::remove_file(known) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        Err(wrong("What the account offered cannot be read again"))
                    }
                    _ => Ok(()),
                }
            });
            if done.is_err() {
                kept.iter().for_each(|name| links::forget(name));
            }
            done.map(|()| old)
        })
        .await?;
        drop(turn);
        renew(&main).await;
        // Until then the old ones were still in use.
        apart(move || {
            old.iter().for_each(|name| links::forget(name));
            Ok(())
        })
        .await?;
        let mut told = outcome(&main, &key).await?;
        if renewed && told["note"].is_null() {
            told["note"] =
                json!("Its tools use the new key from your next step, not in this program.");
        }
        Ok(told)
    };
    whole(work).await
}

async fn remove(
    host: &Shared,
    caller: &Caller,
    id: String,
    asked: Asked<'_>,
) -> Result<Value, Halt> {
    let (main, folder) = (main(host).await?, control(host)?);
    let about = {
        let book = book(folder.clone()).await?;
        let own = changeable(&book, &id, caller)?;
        told(
            &own.connector,
            &own.label,
            &Value::Null,
            None,
            &Given::default(),
        )
    };
    if let Some((sid, mid, call)) = asked {
        ask(host, (sid, mid, call), about).await?;
    }
    let work = async move {
        let _turn = TURN.lock().await;
        let (key, place) = (id.clone(), folder.join(links::FOLDER).join(&id));
        // The line goes after the sign-in, so that a removal that failed can be tried again.
        for own in connect::saved(&main).await? {
            if own.integration.ends_with(&format!("_connection_{id}")) {
                connect::remove(State(main.clone()), Route(own.id)).await?;
            }
        }
        let named = apart(move || {
            let mut named = Vec::new();
            rewrite(&folder, |text| {
                named = secrets(&row(text, &key)?["server"], &key);
                let connector = row(text, &key)?["connector"].take();
                let rows = rows(text, "accounts")?;
                rows.retain(|own| own["id"] != *key);
                // What was allowed to a service is not for who connects it again later.
                if !rows.iter().any(|own| own["connector"] == connector)
                    && let Some(tools) = text.get_mut("tools").and_then(Value::as_object_mut)
                {
                    tools.remove(connector.as_str().unwrap_or_default());
                }
                Ok(())
            })?;
            Ok(named)
        })
        .await?;
        renew(&main).await;
        apart(move || {
            named.iter().for_each(|name| links::forget(name));
            match fs::remove_dir_all(&place) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(wrong("What the account kept on this Mac cannot be removed"))
                }
                _ => Ok(()),
            }
        })
        .await?;
        Ok(json!({"removed":id}))
    };
    whole(work).await
}

/// Runs to its end even when who asked goes away, which would leave a change halfway.
pub(super) async fn whole<T: Send + 'static>(
    work: impl Future<Output = Result<T, Halt>> + Send + 'static,
) -> Result<T, Halt> {
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

/// The folders in use, with the server an account has there.
fn live(main: &Shared, id: &str) -> Vec<(Shared, Arc<Server>)> {
    let hosts = std::iter::once(main.clone()).chain(main.others());
    let found = hosts.filter_map(|host| {
        let servers = host.mcp.clone()?;
        let mut all = servers.all().into_iter();
        let own = all.find(|own| own.link.as_ref().is_some_and(|link| link.id == id))?;
        Some((host, own))
    });
    found.collect()
}

/// A folder that has this account, opened when none is.
async fn holder(main: &Shared, id: &str) -> Result<(Shared, Arc<Server>), Halt> {
    if let Some(found) = live(main, id).into_iter().next() {
        return Ok(found);
    }
    let book = book(control(main)?).await?;
    let own = book.accounts.iter().find(|own| own.id == id);
    for folder in own.iter().flat_map(|own| &own.folders) {
        let opened = main.at(Some(folder)).await;
        if opened.is_ok()
            && let Some(found) = live(main, id).into_iter().next()
        {
            return Ok(found);
        }
    }
    Err(wrong(format!(
        "No open project uses {id} yet. Open one that does and try again."
    )))
}

/// Starts the sign-in of an account, and says where the user finishes it.
async fn enter(main: &Shared, id: &str) -> Result<String, Halt> {
    let (host, server) = holder(main, id).await?;
    let target = server.login().cloned();
    let target: Arc<Target> = target.ok_or_else(|| {
        wrong(format!(
            "{id} has no sign-in: it uses the keys of its `values`"
        ))
    })?;
    let integration = target.integration.clone();
    let given = connect::SignInInput::to(&integration);
    let scope = Scope::at(host.feed.directory.clone());
    let started = connect::sign_in(
        State(main.clone()),
        Route(integration),
        Query(scope),
        Json(given),
    )
    .await
    .map_err(|refused| wrong(crate::codemode::reason(&refused)))?;
    let url = started.0["data"]["url"].as_str().unwrap_or_default();
    Ok(url.to_owned())
}

/// What became of an account that was just added or changed.
async fn outcome(main: &Shared, id: &str) -> Result<Value, Halt> {
    let mut told = json!({});
    match holder(main, id).await {
        Ok((_, server)) => {
            let mut state = server.state.subscribe();
            let settled = state.wait_for(|state| !matches!(state.phase, Phase::Starting));
            let _ = tokio::time::timeout(PATIENCE, settled).await;
            let login = matches!(server.state.borrow().phase, Phase::Login(_));
            if login {
                match enter(main, id).await {
                    Ok(url) => told["url"] = json!(url),
                    Err(halt) => told["note"] = json!(halt.reason()),
                }
            }
        }
        Err(halt) => told["note"] = json!(halt.reason()),
    }
    told["account"] = one(main, id).await?;
    Ok(told)
}

/// What an account offered the last time, without the rest of a file that can be large.
#[derive(Deserialize)]
struct Kept {
    tools: Vec<Value>,
}

/// Every account as it is now, or those a caller may know of.
async fn shown(main: &Shared, caller: Option<&Caller>) -> Result<Vec<Value>, Halt> {
    let folder = control(main)?;
    let book = book(folder.clone()).await?;
    let saved = connect::saved(main).await?;
    let mut found = Vec::new();
    for own in &book.accounts {
        if caller.is_some_and(|caller| !visible(&book, own, caller)) {
            continue;
        }
        let client = owner(&book, own);
        let scope = match (own.shared, own.everywhere, client) {
            (true, ..) => "shared",
            (_, true, _) => "everywhere",
            (.., Some(_)) => "client",
            _ => "project",
        };
        // The folders of another client are not for an agent of this one.
        let limit = caller.and_then(|caller| caller.client(&book));
        let folders = own.folders.iter();
        let folders = folders.filter(|own| limit.is_none_or(|client| inside(client, own)));
        let mut row = json!({"id":own.id,"connector":own.connector,"label":own.label,"about":own.about,
            "scope":scope,"folders":folders.collect::<Vec<_>>(),"readOnly":own.read_only});
        row["client"] = json!(client.map(|own| &own.name));
        let named = |values: &mut dyn Iterator<Item = (&String, &String)>| {
            let secret = values.filter(|(_, value)| value.contains(links::START));
            secret
                .map(|(name, _)| name.clone())
                .collect::<BTreeSet<_>>()
        };
        match &own.server {
            Config::Local {
                command,
                environment,
                ..
            } => {
                row["keys"] = json!(named(&mut environment.iter()));
                let program = command.first().map(Path::new);
                let program = program.and_then(Path::file_name);
                row["program"] = json!(program.map(|own| own.to_string_lossy()));
            }
            Config::Remote { url, headers, .. } => {
                row["keys"] = json!(named(&mut headers.iter()));
                // What follows the address can hold a key.
                row["address"] = json!(url.split(['?', '#']).next());
            }
        }
        let place = folder.join(links::FOLDER).join(&own.id);
        let file = place.join(offered::FILE);
        let (kept, added) = apart(move || {
            let made = fs::metadata(&place).and_then(|own| own.created()).ok();
            let made = made.and_then(|own| own.duration_since(std::time::UNIX_EPOCH).ok());
            let made = made.map(|own| own.as_secs());
            let text = fs::read(file).ok();
            let kept = text.and_then(|text| serde_json::from_slice::<Kept>(&text).ok());
            let kept = kept.map(|own| {
                let reads = own.tools.iter().filter(|own| links::reads(own));
                (own.tools.len(), reads.count())
            });
            Ok((kept, made))
        })
        .await?;
        let (tools, reads) = kept.unwrap_or_default();
        row["tools"] = json!(tools);
        row["reads"] = json!(reads);
        row["added"] = json!(added);
        let end = format!("_connection_{}", own.id);
        let account = saved.iter().rfind(|own| own.integration.ends_with(&end));
        row["signedInAs"] =
            account.map_or(Value::Null, |own| own.value["metadata"]["email"].clone());
        let states = live(main, &own.id);
        let login = states.iter().any(|(_, own)| own.login().is_some());
        row["signs"] = json!(login || account.is_some());
        let states = states
            .iter()
            .map(|(_, own)| own.state.borrow().phase.clone());
        let rank = |phase: &Phase| match phase {
            Phase::Connected(_) => 0,
            Phase::Login(_) => 1,
            Phase::Failed(_) => 2,
            Phase::Starting => 3,
            // It was not tried again, so it says less than the others.
            Phase::Resting => 4,
            Phase::Disabled => 5,
        };
        let (status, error) = match states.min_by_key(rank) {
            Some(Phase::Resting) if account.is_some_and(|own| connect::rejected(&own.value)) => {
                ("needs_auth", None)
            }
            Some(Phase::Connected(_) | Phase::Resting) => ("connected", None),
            Some(Phase::Login(_)) => ("needs_auth", None),
            Some(Phase::Failed(error)) => ("failed", Some(error)),
            Some(Phase::Starting) => ("starting", None),
            Some(Phase::Disabled) => ("disabled", None),
            None if account.is_some_and(|own| connect::rejected(&own.value)) => {
                ("needs_auth", None)
            }
            None if kept.is_some() => ("connected", None),
            None => ("unused", None),
        };
        row["status"] = json!(status);
        row["error"] = json!(error);
        if let Some(fields) = row.as_object_mut() {
            fields.retain(|_, own| !own.is_null() && *own != "" && *own != json!([]));
            fields.entry("folders").or_insert_with(|| json!([]));
        }
        found.push(row);
    }
    found.sort_by_cached_key(|own| {
        let text = |key: &str| own[key].as_str().unwrap_or_default().to_lowercase();
        (
            text("connector"),
            own["scope"] != "everywhere",
            text("label"),
        )
    });
    Ok(found)
}

async fn clients(main: &Shared, caller: &Caller) -> Result<Vec<Value>, Halt> {
    let book = book(control(main)?).await?;
    let only = caller.client(&book).map(|own| own.name.clone());
    let all = book.clients.iter();
    let all = all.filter(|own| only.as_ref().is_none_or(|only| own.name == *only));
    Ok(all
        .map(|own| json!({"name":own.name,"folders":own.folders}))
        .collect())
}

#[derive(Deserialize)]
struct Which {
    #[serde(default)]
    connector: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    id: String,
}

/// What a program gets from one of them.
pub async fn nested(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Halt> {
    let (caller, asked) = (Caller::new(host, true), Some((sid, mid, call)));
    match call.name.strip_prefix(PREFIX).unwrap_or_default() {
        "add" => add(host, &caller, read(call)?, asked).await,
        "change" => change(host, &caller, read(call)?, asked).await,
        "remove" => remove(host, &caller, read::<Which>(call)?.id, asked).await,
        "sign_in" => {
            let id = read::<Which>(call)?.id;
            let main = main(host).await?;
            let about = {
                let book = book(control(host)?).await?;
                let own = changeable(&book, &id, &caller)?;
                told(
                    &own.connector,
                    &own.label,
                    &Value::Null,
                    None,
                    &Given::default(),
                )
            };
            ask(host, (sid, mid, call), about).await?;
            let url = enter(&main, &id).await?;
            Ok(json!({"account":one(&main, &id).await?,"url":url}))
        }
        "find" => {
            let query = read::<Which>(call)?.query;
            Ok(json!({"services":library::services(host, &query).await?}))
        }
        _ => {
            let wanted = read::<Which>(call)?.connector.to_lowercase();
            let main = main(host).await?;
            let mut all = shown(&main, Some(&caller)).await?;
            all.retain(|own| {
                let name = own["connector"].as_str().unwrap_or_default();
                wanted.is_empty() || name.to_lowercase().contains(&wanted)
            });
            for own in &mut all {
                for name in ["signs", "added"] {
                    own.as_object_mut().map(|own| own.remove(name));
                }
            }
            Ok(json!({"accounts":all,"clients":clients(&main, &caller).await?}))
        }
    }
}

/// An account as it is, without waiting for it.
async fn one(main: &Shared, id: &str) -> Result<Value, Halt> {
    let mut all = shown(main, None).await?.into_iter();
    let own = all.find(|own| own["id"] == *id);
    Ok(own.ok_or_else(unavailable)?)
}

pub(super) fn answer(done: Result<Value, Halt>) -> Reply {
    match done {
        Ok(data) => Ok(Json(json!({"data":data}))),
        Err(Halt::Ended(failure)) => Err(failure),
        Err(Halt::Refused(reason)) => Err(failure(
            StatusCode::BAD_REQUEST,
            "InvalidRequestError",
            &reason,
        )),
    }
}

/// What the settings show, and change for the user.
pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let caller = Caller::new(&host, false);
    answer(
        async {
            let main = main(&host).await?;
            let mut all = shown(&main, None).await?;
            let looks = main
                .read(|db| db.looks().map_err(|_| unavailable()))
                .await?;
            let looks = looks
                .into_iter()
                .map(|(key, own)| (key, (own.title, own.icon)))
                .collect::<HashMap<_, _>>();
            for own in &mut all {
                let connector = own["connector"].as_str().unwrap_or_default().to_owned();
                let id = own["id"].as_str().unwrap_or_default();
                let look = looks.get(&connector).or_else(|| looks.get(id));
                own["title"] =
                    json!(look.map_or_else(|| known::capital(&connector), |own| own.0.clone()));
                own["icon"] = json!(look.and_then(|own| own.1.clone()));
            }
            Ok(json!({"accounts":all,"clients":clients(&main, &caller).await?}))
        }
        .await,
    )
}

#[derive(Deserialize)]
pub struct Sought {
    #[serde(default)]
    query: String,
}

/// The services the user can add, best known first.
pub async fn services(State(host): State<Shared>, Query(sought): Query<Sought>) -> Reply {
    let found = library::services(&host, &sought.query).await?;
    Ok(Json(json!({"data":found})))
}

pub async fn create(
    State(host): State<Shared>,
    Query(scope): Query<Scope>,
    Json(given): Json<Given>,
) -> Reply {
    let host = scope.select(&host).await?;
    answer(add(&host, &Caller::new(&host, false), given, None).await)
}

pub async fn edit(
    State(host): State<Shared>,
    Route(id): Route<String>,
    Query(scope): Query<Scope>,
    Json(mut given): Json<Given>,
) -> Reply {
    let host = scope.select(&host).await?;
    given.id = Some(id);
    answer(change(&host, &Caller::new(&host, false), given, None).await)
}

pub async fn delete(
    State(host): State<Shared>,
    Route(id): Route<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    answer(remove(&host, &Caller::new(&host, false), id, None).await)
}

pub async fn sign_in(State(host): State<Shared>, Route(id): Route<String>) -> Reply {
    answer(
        async {
            let main = main(&host).await?;
            Ok(json!({"url":enter(&main, &id).await?}))
        }
        .await,
    )
}
