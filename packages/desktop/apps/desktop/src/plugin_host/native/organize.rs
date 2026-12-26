//! The `app_*` MCP tools: a person asks in a chat, typed or dictated, for what they would do in
//! the sidebar. They cover sections, projects and conversations of the local server.
//!
//! Nothing here deletes a conversation or a file, sends a message, or moves a conversation to
//! another folder: that folder decides what its agent can read and remember.

use opencode_kit::client_mcp::{McpCall, McpResult, McpTool};
use opencode_kit::model::SessionInfo;
use opencode_kit::path;
use opencode_kit::servers::ServerKey;
use rune::Tx;
use serde_json::{Value, json};

use crate::App;
use crate::projects::ProjectsHost as _;
use crate::tabs::pins::{self, PinRef};
use crate::tabs::sections::{self, sessions};
use crate::view::arc::projects::{self, Group, groups, pin_key};

type Reply = Result<Value, String>;

const LIMIT: usize = 50;

pub(super) fn tools() -> Vec<McpTool> {
    if !crate::view::arc::enabled() {
        return Vec::new();
    }
    let conversation = "Conversation ID from app_list. Omit for the current one.";
    let section = "Section name or ID.";
    let project = "Project name, ID or folder.";
    let tool = |name: &str, description: &str, properties: Value, required: Value| {
        McpTool::new(name, description, json!({
            "type": "object", "properties": properties, "required": required, "additionalProperties": false
        }))
    };
    vec![
        tool(
            "app_list",
            "List the sidebar's sections, projects and conversations, newest conversations first. Call it before acting on anything other than the current conversation.",
            json!({
                "query": { "type": "string", "description": "Only conversations whose title, project or section contains this text." },
                "archived": { "type": "boolean", "description": "List archived conversations instead (default false)." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Most conversations to return (default 50)." }
            }),
            json!([]),
        ),
        tool(
            "app_move_conversations",
            "Put conversations in a sidebar section, creating the section if none has that name, or take them out of theirs with section null. Sections only group: files, memory and project stay the same. A section exists as long as it holds a conversation, so creating one needs at least one.",
            json!({
                "conversations": { "type": "array", "minItems": 1, "items": { "type": "string" }, "description": "Conversation IDs from app_list. Omit for the current one." },
                "section": { "type": ["string", "null"], "description": "Section name or ID, or null for none." }
            }),
            json!(["section"]),
        ),
        tool(
            "app_edit_section",
            "Rename a sidebar section, or remove it. Removing keeps its conversations.",
            json!({
                "section": { "type": "string", "description": section },
                "name": { "type": "string", "description": "New name." },
                "remove": { "type": "boolean", "description": "Remove the section." }
            }),
            json!(["section"]),
        ),
        tool(
            "app_create_project",
            "Create a sidebar project from one or more existing folders.",
            json!({
                "name": { "type": "string" },
                "folders": { "type": "array", "minItems": 1, "items": { "type": "string" }, "description": "Absolute paths of existing folders. Supports ~." }
            }),
            json!(["name", "folders"]),
        ),
        tool(
            "app_edit_project",
            "Rename, pin or unpin a sidebar project, or change its folders. Files on disk are never touched.",
            json!({
                "project": { "type": "string", "description": project },
                "name": { "type": "string", "description": "New name." },
                "addFolders": { "type": "array", "items": { "type": "string" }, "description": "Absolute paths of existing folders. Supports ~." },
                "removeFolders": { "type": "array", "items": { "type": "string" }, "description": "Folders to detach. Detaching all of them removes the project from the sidebar and keeps its conversations." },
                "pinned": { "type": "boolean" }
            }),
            json!(["project"]),
        ),
        tool(
            "app_create_conversation",
            "Create an empty conversation in any sidebar project. The user writes its first message. To also start work in the current project, use tools.opencode.session.create with a prompt.",
            json!({
                "project": { "type": "string", "description": format!("{project} Omit for the current conversation's folder.") },
                "title": { "type": "string" },
                "section": { "type": "string", "description": "Section to put it in, created if none has that name." },
                "open": { "type": "boolean", "description": "Show it now, leaving the current conversation (default false)." }
            }),
            json!([]),
        ),
        tool(
            "app_edit_conversation",
            "Rename, pin, archive, restore or open a conversation.",
            json!({
                "conversation": { "type": "string", "description": conversation },
                "title": { "type": "string", "description": "New title." },
                "pinned": { "type": "boolean" },
                "archived": { "type": "boolean", "description": "true archives, false restores. A working conversation can't be archived." },
                "open": { "type": "boolean", "description": "Show it now, leaving the current conversation." }
            }),
            json!([]),
        ),
    ]
}

/// Answers `call` when it names one of these tools, now or once the server replied.
pub(super) fn call(s: &mut App, call: McpCall, tx: &mut Tx) -> Option<McpCall> {
    let act: fn(&mut App, &McpCall, &mut Tx) -> Reply = match call.name.as_str() {
        "app_list" => list,
        "app_move_conversations" => move_conversations,
        "app_edit_section" => edit_section,
        "app_create_project" => create_project,
        "app_edit_project" => edit_project,
        "app_edit_conversation" => edit_conversation,
        "app_create_conversation" => {
            if let Err((call, error)) = create_conversation(s, call) {
                call.respond(McpResult::error(error));
            }
            return None;
        }
        _ => return Some(call),
    };
    if !projects::local(s) {
        call.respond(McpResult::error("These tools only work with this computer's own conversations."));
        return None;
    }
    // The window holds recent conversations. An older one, or one created a moment ago, is read
    // from the server first.
    let archived = flag(&call.arguments, "archived");
    let known = call.name != "app_list" && targets(&call).iter().all(|id| find(s, id).is_some());
    if known {
        respond(s, call, act, tx);
        return None;
    }
    let restoring = call.name == "app_edit_conversation" && archived == Some(false);
    let old = restoring || (call.name == "app_list" && archived == Some(true));
    let here = crate::servers::runtime::active(s).clone();
    s.job_async(move |server| async move {
        let roots = server.fetch_chat_roots(old).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            if *crate::servers::runtime::active(s) != here {
                return call.respond(McpResult::error("The window shows another server now. Try again."));
            }
            match roots {
                Err(error) => call.respond(McpResult::error(format!("Couldn't list conversations: {error}"))),
                Ok(roots) => {
                    let listing = call.name == "app_list";
                    let wanted = targets(&call);
                    for chat in roots {
                        if find(s, &chat.id).is_some() || !(listing || wanted.contains(&chat.id.to_string())) {
                            continue;
                        }
                        if old { s.inbox_file(chat) } else { s.sessions.push(chat) }
                    }
                    respond(s, call, act, tx);
                }
            }
        }) as crate::jobs::Apply
    });
    None
}

fn respond(s: &mut App, call: McpCall, act: fn(&mut App, &McpCall, &mut Tx) -> Reply, tx: &mut Tx) {
    let result = act(s, &call, tx);
    tx.instant();
    call.respond(result.map_or_else(McpResult::error, McpResult::json));
}

fn text<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments[key].as_str().map(str::trim).filter(|text| !text.is_empty())
}

fn flag(arguments: &Value, key: &str) -> Option<bool> {
    arguments[key].as_bool()
}

fn texts(arguments: &Value, key: &str) -> Vec<String> {
    arguments[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(|text| text.trim().to_owned()).collect()
}

/// The conversations a call names, else the one it comes from.
fn targets(call: &McpCall) -> Vec<String> {
    let mut named = texts(&call.arguments, "conversations");
    named.extend(text(&call.arguments, "conversation").map(str::to_owned));
    if named.is_empty() {
        named.extend(call.session_id.clone());
    }
    named
}

fn find<'a>(s: &'a App, id: &str) -> Option<&'a SessionInfo> {
    s.session(id).or_else(|| s.inbox_archived().iter().find(|chat| chat.id == id))
}

/// The conversation `id` belongs to as the sidebar lists it: a subagent counts as its parent.
fn root(s: &App, id: &str) -> Result<SessionInfo, String> {
    find(s, s.root_of(id)).cloned().ok_or_else(|| format!("No conversation {id:?}. Check app_list."))
}

fn section_id(s: &App, name: &str) -> Option<String> {
    let doc = &sections::state(s).doc;
    let lower = name.to_lowercase();
    doc.get(name).or_else(|| doc.sections.iter().find(|x| x.name.to_lowercase() == lower)).map(|x| x.id.clone())
}

fn section_name(name: &str) -> Result<&str, String> {
    if name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err("A section name is one line of at most 80 characters.".to_owned());
    }
    Ok(name)
}

/// Puts `uids` in section `name`, new or not, and returns its name.
fn place(s: &mut App, uids: Vec<String>, name: &str, tx: &mut Tx) -> Result<String, String> {
    let Some(id) = section_id(s, name) else {
        return Ok(sessions::gather(s, uids, section_name(name)?).1);
    };
    sessions::place_many(s, uids, Some(&id), tx);
    Ok(sections::state(s).doc.get(&id).map(|x| x.name.clone()).unwrap_or_default())
}

/// A project as the sidebar shows it: a named one, or a folder on its own (no `id` in its group).
struct Shown {
    key: String,
    group: Group,
}

fn shown_projects(s: &App) -> Vec<Shown> {
    let here = crate::servers::runtime::active(s);
    let named = groups(s).iter().map(|group| Shown { key: pin_key(here, &group.id), group: group.clone() });
    let single = s
        .projects
        .iter()
        .filter(|p| p.id != "global" && !p.directory.is_empty() && !s.is_project_closed(&p.id) && projects::find(groups(s), &p.directory).is_none())
        .map(|p| Shown {
            key: pin_key(here, &p.id),
            group: Group { id: String::new(), name: p.name.clone(), folders: vec![p.directory.clone()] },
        });
    named.chain(single).collect()
}

fn project(s: &App, wanted: &str) -> Result<Shown, String> {
    let lower = wanted.to_lowercase();
    let mut all = shown_projects(s);
    let folder = all.iter().position(|p| p.group.id == wanted || p.group.folders.iter().any(|dir| path::same_directory(dir, wanted)));
    if let Some(at) = folder {
        return Ok(all.swap_remove(at));
    }
    all.retain(|p| p.group.name.to_lowercase() == lower);
    match all.len() {
        0 => Err(format!("No project {wanted:?}. Check app_list.")),
        1 => Ok(all.remove(0)),
        _ => Err(format!(
            "Several projects are named {wanted:?}. Use a folder: {}.",
            all.iter().flat_map(|p| &p.group.folders).cloned().collect::<Vec<_>>().join(", ")
        )),
    }
}

fn project_json(s: &App, project: &Shown) -> Value {
    json!({
        "id": (!project.group.id.is_empty()).then_some(&project.group.id),
        "name": project.group.name,
        "folders": project.group.folders,
        "pinned": sections::state(s).pinned_groups.contains(&project.key),
    })
}

fn folder(raw: &str) -> Result<String, String> {
    let home = raw.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with('/'));
    let full = match (home, std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
        _ => raw.into(),
    };
    if !full.is_absolute() {
        return Err(format!("{raw:?} isn't an absolute path."));
    }
    full.canonicalize()
        .ok()
        .filter(|full| full.is_dir())
        .and_then(|full| full.to_str().map(str::to_owned))
        .ok_or_else(|| format!("No folder at {raw:?}. Create it first."))
}

fn conversation_json(s: &App, chat: &SessionInfo) -> Value {
    let here = crate::servers::runtime::active(s);
    let project = projects::find(groups(s), &chat.directory)
        .map(|group| group.name.as_str())
        .or_else(|| s.project_for_session(chat).filter(|p| p.id != "global").map(|p| p.name.as_str()));
    json!({
        "id": chat.id.as_str(),
        "title": &*chat.title,
        "project": project,
        "folder": chat.directory.as_str(),
        "section": sections::state(s).doc.section_of(&crate::tabs::session_uid(here, &chat.id)).map(|x| x.name.as_str()),
        "pinned": pins::state(s).doc.is_pinned_on(here, &chat.id),
        "archived": chat.is_archived(),
    })
}

fn list(s: &mut App, call: &McpCall, _: &mut Tx) -> Reply {
    let archived = flag(&call.arguments, "archived").unwrap_or(false);
    let query = text(&call.arguments, "query").map(str::to_lowercase);
    let limit = call.arguments["limit"].as_u64().map_or(LIMIT, |limit| limit.clamp(1, 500) as usize);
    let mut seen = std::collections::HashSet::new();
    let mut chats: Vec<&SessionInfo> = s
        .sessions
        .iter()
        .chain(s.inbox_archived())
        .filter(|chat| chat.parent.is_none() && chat.is_archived() == archived && !crate::view::is_automation(&chat.title))
        .filter(|chat| seen.insert(chat.id.as_str()))
        .collect();
    chats.sort_by_key(|chat| std::cmp::Reverse(chat.active_ms()));
    let mut rows: Vec<Value> = chats.into_iter().map(|chat| conversation_json(s, chat)).collect();
    if let Some(query) = query {
        rows.retain(|row| {
            ["title", "project", "folder", "section"].iter().any(|key| row[*key].as_str().is_some_and(|text| text.to_lowercase().contains(&query)))
        });
    }
    let total = rows.len();
    rows.truncate(limit);
    Ok(json!({
        "current": call.session_id.as_deref().map(|id| s.root_of(id)),
        "sections": sections::state(s).doc.sections.iter().map(|x| json!({ "id": x.id, "name": x.name, "conversations": x.members.len() })).collect::<Vec<_>>(),
        "projects": shown_projects(s).iter().map(|p| project_json(s, p)).collect::<Vec<_>>(),
        "conversations": rows,
        "total": total,
    }))
}

fn move_conversations(s: &mut App, call: &McpCall, tx: &mut Tx) -> Reply {
    let here = crate::servers::runtime::active(s).clone();
    let chats = targets(call).iter().map(|id| root(s, id)).collect::<Result<Vec<_>, _>>()?;
    if chats.is_empty() {
        return Err("Name the conversations to move.".to_owned());
    }
    let mut uids: Vec<String> = Vec::new();
    for chat in &chats {
        let uid = crate::tabs::session_uid(&here, &chat.id);
        if !uids.contains(&uid) {
            uids.push(uid);
        }
    }
    if call.arguments["section"].is_null() {
        for uid in &uids {
            sessions::remove(s, uid);
        }
    } else {
        let name = text(&call.arguments, "section").ok_or("A section needs a name.")?;
        place(s, uids, name, tx)?;
    }
    let moved: Vec<Value> = chats.iter().map(|chat| conversation_json(s, chat)).collect();
    let hidden = moved.iter().any(|row| row["pinned"] == true || row["archived"] == true);
    Ok(json!({
        "conversations": moved,
        "note": hidden.then_some("Pinned and archived conversations keep their own place in the sidebar. They show in the section once unpinned or restored."),
    }))
}

fn edit_section(s: &mut App, call: &McpCall, tx: &mut Tx) -> Reply {
    let wanted = text(&call.arguments, "section").ok_or("Name the section.")?;
    let id = section_id(s, wanted).ok_or_else(|| format!("No section {wanted:?}. Check app_list."))?;
    if flag(&call.arguments, "remove") == Some(true) {
        sections::remove_section(s, &id, tx);
        return Ok(json!({ "removed": wanted }));
    }
    let name = section_name(text(&call.arguments, "name").ok_or("Pass a new name, or remove: true.")?)?;
    if section_id(s, name).is_some_and(|other| other != id) {
        return Err(format!("Another section is named {name:?}."));
    }
    sessions::rename(s, &id, name.to_owned());
    Ok(json!({ "id": id, "name": name }))
}

fn create_project(s: &mut App, call: &McpCall, _: &mut Tx) -> Reply {
    let folders = texts(&call.arguments, "folders").iter().map(|raw| folder(raw)).collect::<Result<Vec<_>, _>>()?;
    let group = projects::store(s, None, text(&call.arguments, "name").unwrap_or_default(), distinct(folders))?;
    let key = pin_key(crate::servers::runtime::active(s), &group.id);
    Ok(project_json(s, &Shown { key, group }))
}

fn distinct(folders: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for dir in folders {
        if !kept.iter().any(|other| path::same_directory(other, &dir)) {
            kept.push(dir);
        }
    }
    kept
}

fn edit_project(s: &mut App, call: &McpCall, _: &mut Tx) -> Reply {
    let mut shown = project(s, text(&call.arguments, "project").ok_or("Name the project.")?)?;
    let arguments = &call.arguments;
    let (name, add, gone) = (text(arguments, "name"), texts(arguments, "addFolders"), texts(arguments, "removeFolders"));
    let pin = flag(arguments, "pinned");
    if name.is_none() && add.is_empty() && gone.is_empty() && pin.is_none() {
        return Err("Pass what to change: name, addFolders, removeFolders or pinned.".to_owned());
    }
    if name.is_some() || !add.is_empty() || !gone.is_empty() {
        let mut folders = shown.group.folders.clone();
        for raw in &gone {
            // A folder deleted from the disk can still be detached.
            let dir = folder(raw).unwrap_or_else(|_| raw.clone());
            let before = folders.len();
            folders.retain(|own| !path::same_directory(own, &dir));
            if folders.len() == before {
                return Err(format!("{raw:?} isn't a folder of this project."));
            }
        }
        for raw in &add {
            folders.push(folder(raw)?);
        }
        let single = shown.group.id.is_empty();
        if single && folders.is_empty() {
            return Err("This project is one folder. The user can remove it from its menu in the sidebar.".to_owned());
        }
        let pinned = sections::state(s).pinned_groups.contains(&shown.key);
        let name = name.unwrap_or(&shown.group.name).to_owned();
        let original = (!single).then(|| shown.group.id.clone());
        shown.group = projects::store(s, original.as_deref(), &name, distinct(folders))?;
        if shown.group.folders.is_empty() {
            return Ok(json!({ "removed": name }));
        }
        // A folder on its own becomes a named project, which keeps its pin.
        let key = pin_key(crate::servers::runtime::active(s), &shown.group.id);
        if single && pinned {
            sessions::toggle_project_pin(s, std::mem::replace(&mut shown.key, key.clone()));
            sessions::toggle_project_pin(s, key.clone());
        }
        shown.key = key;
    }
    if pin.is_some_and(|pin| pin != sections::state(s).pinned_groups.contains(&shown.key)) {
        sessions::toggle_project_pin(s, shown.key.clone());
    }
    Ok(project_json(s, &shown))
}

fn edit_conversation(s: &mut App, call: &McpCall, tx: &mut Tx) -> Reply {
    let arguments = &call.arguments;
    let id = targets(call).pop().ok_or("Name the conversation.")?;
    let chat = root(s, &id)?;
    let here = crate::servers::runtime::active(s).clone();
    let (title, pin, archive, open) = (text(arguments, "title"), flag(arguments, "pinned"), flag(arguments, "archived"), flag(arguments, "open"));
    if title.is_none() && pin.is_none() && archive.is_none() && open != Some(true) {
        return Err("Pass what to change: title, pinned, archived or open.".to_owned());
    }
    if archive == Some(true) && !chat.is_archived() && s.family_busy(&chat.id) {
        return Err("This conversation is working. It can be archived once it's done.".to_owned());
    }
    if let Some(title) = title {
        if s.session(&chat.id).is_none() {
            return Err("Restore this conversation before renaming it.".to_owned());
        }
        opencode_feature_session_menu::rename_session(s, &chat.id, title);
    }
    if let Some(pin) = pin {
        let r = PinRef::new(here.clone(), chat.id.to_string());
        pins::update(s, |doc| if pin { doc.pin(r) } else { doc.unpin(&r) });
    }
    if let Some(archive) = archive {
        crate::shell::navigation::archive::set_archived(s, &here, &chat.id, archive, tx);
    }
    if open == Some(true) {
        s.open_session(&here, &chat.id, tx);
    }
    root(s, &chat.id).map(|chat| conversation_json(s, &chat))
}

fn create_conversation(s: &mut App, call: McpCall) -> Result<(), (McpCall, String)> {
    let plan = (|| {
        if !projects::local(s) {
            return Err("These tools only work with this computer's own conversations.".to_owned());
        }
        if let Some(name) = text(&call.arguments, "section") {
            section_name(name)?;
        }
        let from = call.session_id.as_deref().and_then(|id| find(s, id));
        let dir = match text(&call.arguments, "project") {
            Some(wanted) => project(s, wanted)?.group.folders.into_iter().next(),
            None => from.map(|chat| chat.directory.to_string()),
        };
        let dir = dir.ok_or("Name a project.")?;
        if !std::path::Path::new(&dir).is_dir() {
            return Err(format!("The folder {dir:?} no longer exists."));
        }
        Ok((dir, from.and_then(|chat| chat.model.clone())))
    })();
    let (dir, model) = match plan {
        Ok(plan) => plan,
        Err(error) => return Err((call, error)),
    };
    let here = crate::servers::runtime::active(s).clone();
    s.job_async(move |server| async move {
        let title = text(&call.arguments, "title").map(str::to_owned);
        let id = opencode_kit::client::session_id();
        let mut created = server.create_session_as(&id, &dir, None, model.as_deref()).await;
        let mut renamed = Ok(());
        if let (Ok(info), Some(title)) = (&mut created, title) {
            renamed = server.rename_session(&info.id, &title).await;
            if renamed.is_ok() {
                info.title = title.into();
            }
        }
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let info = match created {
                Ok(info) => info,
                Err(error) => return call.respond(McpResult::error(format!("Couldn't create the conversation: {error}"))),
            };
            call_done(s, call, &here, info, renamed.err().map(|error| error.to_string()), tx);
        }) as crate::jobs::Apply
    });
    Ok(())
}

fn call_done(s: &mut App, call: McpCall, here: &ServerKey, info: SessionInfo, untitled: Option<String>, tx: &mut Tx) {
    if crate::servers::runtime::active(s) != here {
        return call.respond(McpResult::json(json!({ "id": info.id.as_str(), "note": "Created, but the window shows another server now." })));
    }
    if s.session(&info.id).is_none() {
        s.sessions.insert(0, info.clone());
    }
    let placed = text(&call.arguments, "section").map(|name| place(s, vec![crate::tabs::session_uid(here, &info.id)], name, tx));
    if flag(&call.arguments, "open") == Some(true) {
        s.open_session(here, &info.id, tx);
    }
    tx.instant();
    let mut result = conversation_json(s, &info);
    if let Some(error) = untitled.or_else(|| placed.and_then(Result::err)) {
        result["note"] = format!("Created, but not everything was applied: {error}").into();
    }
    call.respond(McpResult::json(result));
}
