//! Settings › Connectors: the services agents use, the accounts of each and where they serve. Agents
//! connect most of them themselves; this page shows the result and lets the user correct it.
use super::*;
use crate::settings::{SETTINGS_PAGES, pages as settings};
use opencode_kernel::{KernelBuilder, Slot};
use opencode_ui::widgets;
use rune_kit::ButtonVariant;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

mod details;
mod form;

const PATIENCE: Duration = Duration::from_secs(20);
/// A new account is started before the service answers.
const LONGEST: Duration = Duration::from_secs(90);
const ROUTE: &str = "/api/experimental/connections";
/// The side of a service's picture, in points, and in pixels for the sharpest screens.
const MARK: f32 = 28.0;
const SIDE: u32 = 84;
/// From how many services on they can be searched.
const MANY: usize = 8;

static STATE: Slot<State> = Slot::new();

#[derive(Default)]
struct State {
    /// Whether the page is open.
    shown: bool,
    /// Whether the service may know more than what is here.
    stale: bool,
    reading: bool,
    failed: bool,
    accounts: Option<Vec<Account>>,
    clients: Vec<Client>,
    marks: HashMap<String, [rune::Pixels; 2]>,
    form: Option<form::Form>,
    /// The connector whose page shows.
    open: Option<details::Open>,
}

/// An account, as the service tells it.
#[derive(Deserialize, Clone, Default)]
#[serde(default, rename_all = "camelCase")]
struct Account {
    id: String,
    connector: String,
    /// The name of the service.
    title: String,
    /// Whose account it is.
    label: String,
    scope: String,
    client: Option<String>,
    folders: Vec<String>,
    read_only: bool,
    signed_in_as: Option<String>,
    status: String,
    error: Option<String>,
    reads: u32,
    /// Whether it signs in, rather than using keys.
    signs: bool,
    keys: Vec<String>,
    icon: Option<String>,
    about: String,
    address: Option<String>,
    program: Option<String>,
    /// When it was added, in seconds.
    added: Option<u64>,
}

#[derive(Deserialize, Clone)]
struct Client {
    name: String,
    folders: Vec<String>,
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&STATE);
    form::register(b);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.connections", |s, _, _| settle(s));
}

pub(crate) fn offered(s: &App) -> bool {
    projects::local(s)
}

/// What a story shows, with a dialog or none.
#[cfg(feature = "stories")]
pub(crate) fn seed(s: &mut App, accounts: Value, clients: Value, dialog: &str) {
    let state = s.kernel.slots.get_mut(&STATE);
    let mut accounts = serde_json::from_value::<Vec<Account>>(accounts).unwrap_or_default();
    state.marks = marks(&mut accounts);
    state.accounts = Some(accounts);
    state.clients = serde_json::from_value(clients).unwrap_or_default();
    form::seed(s, dialog);
}

/// What a story shows of one connector.
#[cfg(feature = "stories")]
pub(crate) fn seed_details(s: &mut App, connector: &str, rights: bool, found: Value, used: Value) {
    details::seed(s, connector, rights, found, used);
}

pub(crate) fn stamp(s: &App) -> u64 {
    s.kernel.slots.version(&STATE)
}

pub(crate) fn refresh(s: &mut App) {
    let state = s.kernel.slots.untracked(&STATE);
    if state.shown && !state.stale {
        s.kernel.slots.get_mut(&STATE).stale = true;
    }
    details::refresh(s);
}

/// The pictures of the services, drawn once.
fn marks(accounts: &mut [Account]) -> HashMap<String, [rune::Pixels; 2]> {
    let drawn = accounts.iter_mut().filter_map(|own| {
        let drawn = servers::picture(&own.icon.take()?, SIDE)?;
        Some((own.connector.clone(), drawn))
    });
    drawn.collect()
}

/// Reads the accounts when the page opens, and again when one changed while it shows.
fn settle(s: &mut App) -> bool {
    let shown = s.settings_open() && s.kernel.slots.untracked(&SETTINGS_PAGES).page == Page::Connections;
    let state = s.kernel.slots.untracked(&STATE);
    if state.shown != shown {
        let state = s.kernel.slots.get_mut(&STATE);
        (state.shown, state.stale) = (shown, shown);
        if !shown {
            // The page starts from its list the next time.
            state.open = None;
        }
    }
    if offered(s) && s.persists() {
        details::settle(s);
    }
    let state = s.kernel.slots.untracked(&STATE);
    if !state.shown || !state.stale || state.reading || !offered(s) || !s.persists() {
        return false;
    }
    let state = s.kernel.slots.get_mut(&STATE);
    (state.stale, state.reading) = (false, true);
    s.job_async(move |server| async move {
        #[derive(Deserialize)]
        struct Found {
            accounts: Vec<Account>,
            clients: Vec<Client>,
        }
        let reply = server.get_within(ROUTE, PATIENCE).await.map_err(|why| why.to_string());
        let found = reply.and_then(|own| serde_json::from_value::<Found>(own["data"].clone()).map_err(|why| why.to_string()));
        let found = found.map(|mut found| {
            let marks = marks(&mut found.accounts);
            (found, marks)
        });
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let state = s.kernel.slots.get_mut(&STATE);
            (state.reading, state.failed) = (false, found.is_err());
            match found {
                Ok((found, marks)) => (state.accounts, state.clients, state.marks) = (Some(found.accounts), found.clients, marks),
                Err(why) => eprintln!("ArcCode: the connectors could not be read: {why}"),
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
    false
}

/// What the service says went wrong, without the request it answers.
fn reason(why: &opencode_kit::wire_error::WireError) -> String {
    why.message().map_or_else(|| why.to_string(), str::to_owned)
}

/// Sends a change the page already shows, or reads again what is true.
fn send(s: &mut App, method: &'static str, path: String, body: Value) {
    s.job_async(move |server| async move {
        let sent = server.write_within(method, &format!("{ROUTE}{path}"), Some(body), LONGEST).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            match sent {
                Ok(told) => finish(s, &told["data"], tx),
                Err(why) => crate::status_toast::fail(s, t!("common.requestFailed"), reason(&why)),
            }
            refresh(s);
            tx.instant();
        }) as crate::jobs::Apply
    });
}

/// Opens the page where the user signs in, when a change needs it.
fn finish(s: &mut App, told: &Value, tx: &mut Tx) {
    if let Some(url) = told["url"].as_str().filter(|own| !own.is_empty()) {
        crate::open_in::open_external(tx, url);
        let title = tr("Continue in your browser to sign in", "Terminez la connexion dans votre navigateur");
        crate::status_toast::say(s, title, "");
    }
}

fn sign_in(s: &mut App, id: &str) {
    send(s, "POST", format!("/{id}/sign-in"), json!({}));
}

fn french() -> bool {
    opencode_i18n::locale().id() == "fr"
}

fn last(folder: &str) -> &str {
    folder.trim_end_matches('/').rsplit('/').next().unwrap_or(folder)
}

/// Which projects use an account.
fn place(own: &Account) -> String {
    match (&*own.scope, &own.client) {
        ("everywhere", _) => tr("All my projects", "Tous mes projets").to_owned(),
        ("shared", _) => tr("All projects, clients included", "Tous les projets, clients compris").to_owned(),
        ("client", Some(name)) => format!("{} {name}", tr("Only for", "Seulement pour")),
        _ => {
            let names = own.folders.iter().take(3).map(|own| last(own)).collect::<Vec<_>>().join(", ");
            match own.folders.len().saturating_sub(3) {
                0 => names,
                more => format!("{names} +{more}"),
            }
        }
    }
}

fn mark(s: &App, p: &Pal, own: &Account, side: f32) -> El {
    let tile = el().size(side, side).radius(side / 4.0).a11y_hidden();
    match s.kernel.slots.get(&STATE).marks.get(&own.connector) {
        Some(drawn) => tile.pixels_fit(&drawn[usize::from(p.dark)], rune::SurfaceFit::Fit),
        None => {
            let letter = own.title.chars().next().unwrap_or('?').to_uppercase().collect::<String>();
            tile.center().fill(p.layer3).child(text(letter).font(UI_MED).color(p.muted))
        }
    }
}

fn manage(s: &mut App, own: Account, anchor: String, tx: &mut Tx) {
    let sign = match own.status.as_str() {
        "needs_auth" => tr("Sign in…", "Se connecter…"),
        _ => tr("Sign in again…", "Se reconnecter…"),
    };
    let mut menu = Menu::new(own.label.clone())
        .align(Align::End)
        .min_width(230.0)
        .item(Item::new("edit", tr("Edit…", "Modifier…")).icon(&ic::EDIT))
        .item(Item::new("another", tr("Add another account…", "Ajouter un autre compte…")).icon(&ic::PLUS));
    if own.signs {
        menu = menu.item(Item::new("sign", sign).icon(&ic::REFRESH));
    }
    // Without a tool known to change nothing, this would leave none.
    menu = menu
        .item(Item::new("reads", tr("Read only", "Lecture seule")).checked(own.read_only).enabled(own.read_only || own.reads > 0))
        .separator()
        .item(Item::new("remove", tr("Remove…", "Retirer…")).danger(true).icon(&ic::TRASH));
    popup::open_drawn(s, menu, anchor, tx, move |s: &mut App, picked, tx| match picked {
        Some("edit") => form::edit(s, own, tx),
        Some("another") => form::another(s, &own, tx),
        Some("sign") => sign_in(s, &own.id),
        Some("reads") => {
            let accounts = s.kernel.slots.get_mut(&STATE).accounts.iter_mut().flatten();
            accounts.filter(|one| one.id == own.id).for_each(|one| one.read_only = !own.read_only);
            tx.instant();
            send(s, "PATCH", format!("/{}", own.id), json!({"readOnly":!own.read_only}));
        }
        Some("remove") => form::remove(s, own, tx),
        _ => {}
    });
}

/// An account: under the name of its service, or on a line of its own. `here` is the page of its connector.
fn account(s: &App, p: &Pal, own: &Account, alone: bool, here: bool) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let title = if alone { own.title.clone() } else { own.label.clone() };
    let mut about = Vec::new();
    // Most accounts of a client bear its name, which is said next.
    if alone && own.client.as_ref() != Some(&own.label) {
        about.push(own.label.clone());
    }
    about.push(place(own));
    about.extend(own.signed_in_as.clone().filter(|own_name| *own_name != own.label));
    about.extend(own.read_only.then(|| tr("Read only", "Lecture seule").to_owned()));
    let trouble = match &*own.status {
        "needs_auth" if own.signs => Some(tr("Sign in to use it.", "Connectez-vous pour l’utiliser.").to_owned()),
        "needs_auth" => Some(tr("The service refuses its key.", "Le service refuse sa clé.").to_owned()),
        "failed" if own.error.as_ref().is_some_and(|why| why.contains("Connection refused")) => Some(
            tr(
                "The service cannot be reached. Open its app if it is closed.",
                "Le service est injoignable. Ouvrez son app si elle est fermée.",
            )
            .to_owned(),
        ),
        "failed" => Some(own.error.clone().unwrap_or_else(|| tr("The service does not answer.", "Le service ne répond pas.").to_owned())),
        _ => None,
    };
    let connector = own.connector.clone();
    let words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(text(title.clone()).key("title").font(UI_MED).color(p.text).truncate())
        .child(text(about.join(" · ")).font(UI).color(p.muted).truncate())
        .children(trouble.map(|words| text(words).font(UI).color(if own.status == "failed" { p.danger } else { p.text }).w_full().max_lines(2).wrap()));
    let lead = match (here, alone) {
        (true, _) => None,
        (_, true) => Some(mark(s, p, own, MARK)),
        _ => Some(el().size(MARK, 1.0)),
    };
    let face = row().grow(1.0).shrink().min_w(0.0).gap(12.0).center_y().children(lead).child(words);
    let face = match here {
        true => face,
        false => pressed(p, face.key("open"), title, connector),
    };
    let fine = (here && own.status == "connected").then(|| text(tr("Connected", "Connecté")).font(UI).color(p.success));
    let asked = own.clone();
    let sign = (own.status == "needs_auth").then(|| {
        let words = if own.signs { tr("Sign in", "Se connecter") } else { tr("Change the key", "Changer la clé") };
        widgets::button(words, ButtonVariant::Contrast)
            .on_press(move |s: &mut App, tx: &mut Tx| match asked.signs {
                true => sign_in(s, &asked.id),
                false => form::edit(s, asked.clone(), tx),
            })
            .build(kit)
            .key("sign")
            .described_by("title")
    });
    let anchor = format!("connection-manage-{}", own.id);
    let (at, one) = (anchor.clone(), own.clone());
    let more = row()
        .key(anchor.clone())
        .role("button")
        .label(format!("{} {}", tr("Manage", "Gérer"), own.label))
        .size(28.0, 28.0)
        .center()
        .radius(6.0)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .child(icon(&ic::OUTLINE_DOTS, 16.0).color(p.icon_muted))
        .menu_button(anchor, move |s: &mut App, tx: &mut Tx| manage(s, one.clone(), at.clone(), tx));
    row()
        .key(format!("connection-{}", own.id))
        .w_full()
        .py(if alone { 12.0 } else { 8.0 })
        .gap(12.0)
        .center_y()
        .child(face)
        .children(fine)
        .children(sign)
        .child(more)
}

/// What opens the page of a connector.
fn pressed(p: &Pal, face: El, title: String, connector: String) -> El {
    face.role("button")
        .label(title)
        .radius(6.0)
        .focus_default(p)
        .on_press(move |s: &mut App, tx: &mut Tx| details::open(s, connector.clone(), tx))
}

/// A service with its accounts, in the order the service gives them.
fn service(s: &App, p: &Pal, accounts: &[&Account]) -> Option<El> {
    let first = accounts.first()?;
    if accounts.len() == 1 {
        return Some(account(s, p, first, true, false));
    }
    let count = format!("{} {}", accounts.len(), tr("accounts", "comptes"));
    let head = pressed(p, row().key("open"), first.title.clone(), first.connector.clone())
        .w_full()
        .pt(4.0)
        .pb(2.0)
        .gap(12.0)
        .center_y()
        .child(mark(s, p, first, MARK))
        .child(text(first.title.clone()).font(UI_MED).color(p.text))
        .child(text(count).font(UI).color(p.muted));
    let rows = accounts.iter().map(|own| account(s, p, own, false, false));
    Some(col().key(format!("service-{}", first.connector)).w_full().py(8.0).child(head).children(rows))
}

pub(crate) fn page(s: &App, p: &Pal) -> El {
    if let Some(open) = details::page(s, p) {
        return open;
    }
    let state = s.kernel.slots.get(&STATE);
    let add = widgets::button(tr("Add", "Ajouter"), ButtonVariant::Contrast)
        .on_press(|s: &mut App, tx: &mut Tx| form::find(s, tx))
        .build(&opencode_ui::palette::kit(p))
        .key("connection-add");
    let about = tr(
        "The services your agents use, and with which account. You can also just ask an agent to connect one.",
        "Les services que vos agents utilisent, et avec quel compte. Vous pouvez aussi simplement demander à un agent d’en connecter un.",
    );
    let header = settings::header_with(p, t!("rune.arc.connections"), about, Some(add));
    let note = |words: &str| text(words.to_owned()).font(UI).color(p.muted).w_full().wrap();
    let Some(accounts) = &state.accounts else {
        let words = match state.failed {
            true => tr("The connectors could not be read.", "Les connecteurs n’ont pas pu être lus."),
            false => tr("Loading…", "Chargement…"),
        };
        return settings::page(p, "settings-connections-page", header, note(words));
    };
    let mut body = col().w_full().gap(32.0);
    let mut services: Vec<Vec<&Account>> = Vec::new();
    let mut known = HashMap::new();
    for own in accounts {
        let at = *known.entry(&own.connector).or_insert(services.len());
        match services.get_mut(at) {
            Some(list) => list.push(own),
            None => services.push(vec![own]),
        }
    }
    services.sort_by_cached_key(|own| own.first().map(|own| own.title.to_lowercase()));
    let edit = &s.kernel.slots.get(&SETTINGS_PAGES).connections;
    let searchable = services.len() > MANY;
    let sought = if searchable { edit.text.trim().to_lowercase() } else { String::new() };
    if searchable {
        let hint = tr("Search a service, an account or a client", "Chercher un service, un compte ou un client");
        body = body.child(settings::filter_field::<App>(p, "settings-connections-search", hint, edit, |state| &mut state.connections));
    }
    let matches = |own: &Account| {
        let client = own.client.as_deref().unwrap_or_default();
        let words = format!("{} {} {} {client} {}", own.title, own.connector, own.label, own.signed_in_as.as_deref().unwrap_or_default());
        sought.split_whitespace().all(|word| words.to_lowercase().contains(word))
    };
    for list in &mut services {
        list.retain(|own| matches(own));
    }
    // What needs the user comes first, and only once.
    let troubled = |own: &Account| matches!(&*own.status, "needs_auth" | "failed");
    let broken = services.iter().flatten().filter(|own| troubled(own)).map(|own| account(s, p, own, true, false)).collect::<Vec<_>>();
    for list in &mut services {
        list.retain(|own| !troubled(own));
    }
    let fine = services.iter().filter_map(|own| service(s, p, own)).collect::<Vec<_>>();
    if accounts.is_empty() {
        body = body.child(note(tr(
            "Nothing is connected yet. Add a service, or ask an agent: “Connect my Supabase account”.",
            "Rien n’est encore connecté. Ajoutez un service, ou demandez à un agent : « Connecte mon compte Supabase ».",
        )));
    } else if broken.is_empty() && fine.is_empty() {
        body = body.child(note(tr("Nothing matches.", "Aucun résultat.")));
    }
    if !broken.is_empty() {
        let title = tr("To check", "À vérifier");
        body = body.child(settings::section(p, "connections-broken", Some(title), settings::catalog(p, "connections-broken-list", broken)));
    }
    if !fine.is_empty() {
        body = body.child(settings::catalog(p, "connections-list", fine));
    }
    settings::page(p, "settings-connections-page", header, body)
}
