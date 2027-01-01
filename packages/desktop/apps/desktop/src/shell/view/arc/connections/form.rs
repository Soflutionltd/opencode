//! The dialog that adds an account, changes one, or asks before one is removed.
use super::*;
use opencode_kernel::{AppOverlays, OverlayRegistration};
use opencode_ui::widgets::{DialogKind, DialogSize, Fit};
use rune::{FileDialogOptions, TextEdit};
use rune_kit::TextInput;
use std::collections::BTreeMap;

const DIALOG: &str = "dialog.arc_connection";

pub(super) struct Form {
    step: Step,
    /// Tells an answer for this dialog from one for another that was open before it.
    turn: u64,
    busy: bool,
    error: Option<String>,
}

enum Step {
    Find(Box<Search>),
    Fill(Box<Draft>),
    Remove(Box<Account>),
}

#[derive(Default)]
struct Search {
    words: TextEdit,
    /// `None` until the service answers.
    found: Option<Vec<Offer>>,
}

/// A service that can be added.
#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Offer {
    /// What the library calls it.
    item: Option<String>,
    name: String,
    about: String,
    needs: Vec<Need>,
    /// What agents call it, when it is known.
    connector: Option<String>,
    /// The account it is reached like.
    like: Option<String>,
    /// An address the user gave.
    url: Option<String>,
}

#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Need {
    name: String,
    about: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Everywhere,
    Project,
    Client,
}

/// What the user says of an account.
struct Draft {
    offer: Offer,
    /// The account as it was, when it is changed.
    own: Option<Account>,
    name: TextEdit,
    reach: Reach,
    /// A client that is known. Without one, it is a new one.
    client: Option<String>,
    client_name: TextEdit,
    folders: Vec<String>,
    /// Whether where it serves was touched.
    moved: bool,
    keys: Vec<(Need, TextEdit)>,
}

pub(super) fn register(b: &mut KernelBuilder<App>) {
    b.register_overlay(
        OverlayRegistration::<App>::new(DIALOG)
            .with_render(crate::overlays::layer::ACTION_DIALOG, dialog)
            .with_dismiss(close),
    );
}

fn open(s: &mut App, step: Step, tx: &mut Tx) {
    let turn = s.kernel.slots.version(&STATE);
    s.kernel.slots.get_mut(&STATE).form = Some(Form { step, turn, busy: false, error: None });
    tx.instant();
    s.on_overlay_opened(DIALOG, None);
}

fn close(s: &mut App, tx: &mut Tx) {
    if s.kernel.slots.get_mut(&STATE).form.take().is_some() {
        tx.instant();
        s.on_overlay_closed(DIALOG);
    }
}

fn form(s: &mut App) -> Option<&mut Form> {
    s.kernel.slots.get_mut(&STATE).form.as_mut()
}

fn draft(s: &mut App) -> Option<&mut Draft> {
    match &mut form(s)?.step {
        Step::Fill(own) => Some(own),
        _ => None,
    }
}

fn focused(words: &str) -> TextEdit {
    let mut edit = TextEdit::new(words);
    edit.focused = true;
    edit
}

pub(super) fn find(s: &mut App, tx: &mut Tx) {
    open(s, Step::Find(Box::new(Search { words: focused(""), found: None })), tx);
    search(s);
}

pub(super) fn remove(s: &mut App, own: Account, tx: &mut Tx) {
    open(s, Step::Remove(Box::new(own)), tx);
}

pub(super) fn another(s: &mut App, own: &Account, tx: &mut Tx) {
    let needs = own.keys.iter().map(|name| Need { name: name.clone(), about: String::new() });
    let offer = Offer { name: own.title.clone(), needs: needs.collect(), connector: Some(own.connector.clone()), like: Some(own.id.clone()), ..Offer::default() };
    fill(s, offer, tx);
}

pub(super) fn edit(s: &mut App, own: Account, tx: &mut Tx) {
    open(s, Step::Fill(Box::new(changed(own))), tx);
}

/// An account as it is, to be changed.
fn changed(own: Account) -> Draft {
    let keys = own.keys.iter().map(|name| (Need { name: name.clone(), about: String::new() }, TextEdit::new("")));
    Draft {
        offer: Offer { name: own.title.clone(), ..Offer::default() },
        name: focused(&own.label),
        reach: match &*own.scope {
            "everywhere" => Reach::Everywhere,
            "client" => Reach::Client,
            _ => Reach::Project,
        },
        client: own.client.clone(),
        client_name: TextEdit::new(""),
        folders: own.folders.clone(),
        moved: false,
        keys: keys.collect(),
        own: Some(own),
    }
}

/// Asks about a new account of this service.
fn fill(s: &mut App, offer: Offer, tx: &mut Tx) {
    let state = s.kernel.slots.get(&STATE);
    let accounts = state.accounts.iter().flatten();
    let others = accounts.filter(|own| Some(&own.connector) == offer.connector.as_ref()).count();
    let (reach, client) = match (others, state.clients.first()) {
        (0, _) => (Reach::Everywhere, None),
        // The account of every project is there already: this one is for some of them.
        (_, Some(first)) => (Reach::Client, Some(first.name.clone())),
        (_, None) => (Reach::Project, None),
    };
    let draft = Draft {
        name: focused(if others == 0 { tr("My account", "Mon compte") } else { "" }),
        keys: offer.needs.iter().map(|own| (own.clone(), TextEdit::new(""))).collect(),
        offer,
        own: None,
        reach,
        client,
        client_name: TextEdit::new(""),
        folders: vec![],
        moved: true,
    };
    open(s, Step::Fill(Box::new(draft)), tx);
}

#[cfg(feature = "stories")]
pub(super) fn seed(s: &mut App, dialog: &str) {
    let accounts = s.kernel.slots.get(&STATE).accounts.iter().flatten();
    let own = accounts.clone().find(|own| own.id == "supabase-martin").cloned();
    let step = match (dialog, own) {
        ("add", _) => {
            let offer = |name: &str, about: &str| Offer { name: name.into(), about: about.into(), ..Offer::default() };
            let found = vec![offer("Notion", "Pages and databases of your workspace"), offer("Sentry", "Errors and performance of your apps")];
            Step::Find(Box::new(Search { words: focused(""), found: Some(found) }))
        }
        ("edit", Some(own)) => Step::Fill(Box::new(changed(own))),
        _ => return,
    };
    s.kernel.slots.get_mut(&STATE).form = Some(Form { step, turn: 0, busy: false, error: None });
}

/// What to call the service at an address: `notion` for `https://mcp.notion.com/mcp`.
fn called(url: &str) -> Option<String> {
    let host = url.strip_prefix("https://")?.split(['/', '?', '#', ':']).next()?;
    let mut parts = host.rsplit('.');
    let (end, name) = (parts.next()?, parts.next()?);
    let known = |own: &str| !own.is_empty() && own.chars().all(|one| one.is_ascii_alphanumeric() || one == '-');
    (known(end) && known(name)).then(|| name.to_owned())
}

fn search(s: &mut App) {
    let Some(Form { step: Step::Find(own), turn, .. }) = form(s) else { return };
    let (words, turn) = (own.words.text.trim().to_owned(), *turn);
    if let Some(name) = called(&words) {
        own.found = Some(vec![Offer { name: name.clone(), about: words.clone(), url: Some(words), connector: Some(name), ..Offer::default() }]);
        return;
    }
    s.job_async(move |server| async move {
        let query = opencode_kit::client::encode_component(&words);
        let reply = server.get_within(&format!("{ROUTE}/services?query={query}"), PATIENCE).await;
        let found = reply.map(|own| serde_json::from_value::<Vec<Offer>>(own["data"].clone()).unwrap_or_default());
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let Some(form) = form(s).filter(|own| own.turn == turn) else { return };
            let Step::Find(own) = &mut form.step else { return };
            // Another word was typed meanwhile, and has its own answer coming.
            if own.words.text.trim() != words {
                return;
            }
            match found {
                Ok(found) => (own.found, form.error) = (Some(found), None),
                Err(why) => form.error = Some(reason(&why)),
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
}

fn add_folder(s: &mut App, tx: &mut Tx) {
    let Some(own) = draft(s) else { return };
    let options = FileDialogOptions { title: t!("rune.arc.addFolder").into(), directory: own.folders.last().map(Into::into), ..Default::default() };
    tx.open_folder(options, |s: &mut App, picked, tx| {
        tx.instant();
        let picked = match picked {
            Ok(Some(picked)) => picked,
            Ok(None) => return,
            Err(why) => return crate::status_toast::fail(s, t!("rune.status.folderPickerFailed"), why.to_string()),
        };
        let Some(own) = draft(s) else { return };
        let picked = picked.to_string_lossy().into_owned();
        if !own.folders.contains(&picked) {
            own.folders.push(picked);
            own.moved = true;
        }
    });
}

/// Whether what is there is enough to go on.
fn ready(own: &Draft) -> bool {
    let typed = |edit: &TextEdit| !edit.text.trim().is_empty();
    let placed = !own.moved
        || match own.reach {
            Reach::Everywhere => true,
            Reach::Project => !own.folders.is_empty(),
            Reach::Client => own.client.is_some() || (typed(&own.client_name) && !own.folders.is_empty()),
        };
    typed(&own.name) && placed && (own.own.is_some() || own.keys.iter().all(|(_, key)| typed(key)))
}

/// Whether the service has another account of this name, which the service would refuse.
fn taken(s: &App) -> bool {
    let state = s.kernel.slots.get(&STATE);
    let Some(Form { step: Step::Fill(own), .. }) = &state.form else { return false };
    let name = own.name.text.trim().to_lowercase();
    if own.own.as_ref().is_some_and(|old| old.label.to_lowercase() == name) {
        return false;
    }
    let same = |other: &&Account| match (&own.own, &own.offer.connector) {
        (Some(old), _) => other.connector == old.connector && other.id != old.id,
        (None, Some(connector)) => other.connector == *connector,
        (None, None) => other.title.eq_ignore_ascii_case(&own.offer.name),
    };
    state.accounts.iter().flatten().filter(same).any(|other| other.label.to_lowercase() == name)
}

fn submit(s: &mut App, tx: &mut Tx) {
    if taken(s) {
        if let Some(form) = form(s) {
            form.error = Some(
                tr(
                    "This service already has an account with this name. Choose another one.",
                    "Ce service a déjà un compte à ce nom. Choisissez-en un autre.",
                )
                .to_owned(),
            );
        }
        return tx.instant();
    }
    let Some(form) = form(s).filter(|own| !own.busy) else { return };
    let (method, path, body) = match &form.step {
        Step::Find(own) => {
            if let Some(first) = own.found.iter().flatten().next().cloned() {
                fill(s, first, tx);
            }
            return;
        }
        Step::Remove(own) => ("DELETE", format!("/{}", own.id), json!({})),
        Step::Fill(own) => {
            if !ready(own) {
                return;
            }
            let values = own.keys.iter().filter(|(_, key)| !key.text.trim().is_empty());
            let values = values.map(|(need, key)| (&need.name, key.text.trim())).collect::<BTreeMap<_, _>>();
            let mut body = json!({"label":own.name.text.trim(),"values":values});
            if own.moved {
                let (scope, folders) = match (own.reach, &own.client) {
                    (Reach::Everywhere, _) => ("everywhere", None),
                    (Reach::Project, _) => ("project", Some(&own.folders)),
                    (Reach::Client, Some(client)) => {
                        body["client"] = json!(client);
                        ("client", None)
                    }
                    (Reach::Client, None) => {
                        body["client"] = json!(own.client_name.text.trim());
                        ("client", Some(&own.folders))
                    }
                };
                body["scope"] = json!(scope);
                if let Some(folders) = folders {
                    body["folders"] = json!(folders);
                }
            }
            match &own.own {
                Some(old) => ("PATCH", format!("/{}", old.id), body),
                None => {
                    for (name, value) in [("item", &own.offer.item), ("like", &own.offer.like), ("connector", &own.offer.connector), ("url", &own.offer.url)] {
                        if let Some(value) = value {
                            body[name] = json!(value);
                        }
                    }
                    ("POST", String::new(), body)
                }
            }
        }
    };
    (form.busy, form.error) = (true, None);
    let turn = form.turn;
    tx.instant();
    s.job_async(move |server| async move {
        let sent = server.write_within(method, &format!("{ROUTE}{path}"), Some(body), LONGEST).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            refresh(s);
            tx.instant();
            let here = self::form(s).filter(|own| own.turn == turn);
            match (sent, here) {
                (Ok(told), here) => {
                    if here.is_some() {
                        close(s, tx);
                    }
                    finish(s, &told["data"], tx);
                }
                (Err(why), Some(form)) => (form.busy, form.error) = (false, Some(reason(&why))),
                (Err(why), None) => crate::status_toast::fail(s, t!("common.requestFailed"), reason(&why)),
            }
        }) as crate::jobs::Apply
    });
}

fn field(p: &Pal, title: &str, inside: El) -> El {
    col().w_full().gap(6.0).child(text(title.to_owned()).font(UI_MED).color(p.text)).child(inside)
}

fn offers(p: &Pal, own: &Search) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let hint = tr("Name of the service, or its https address", "Nom du service, ou son adresse https");
    let input = TextInput::new(&own.words)
        .large()
        .width(None)
        .label(hint)
        .placeholder(hint)
        .selection_style(p.field_selection)
        .on_edit_opt(|s: &mut App| match &mut form(s)?.step {
            Step::Find(own) => Some(&mut own.words),
            _ => None,
        })
        .on_change(|s: &mut App, tx: &mut Tx| {
            tx.instant();
            search(s);
        })
        .on_submit(submit)
        .build(kit)
        .key("connection-words")
        .autofocus();
    let rows = own.found.iter().flatten().enumerate().map(|(at, offer)| {
        let picked = offer.clone();
        row()
            .key(format!("connection-offer-{at}"))
            .role("button")
            .label(offer.name.clone())
            .w_full()
            .px(8.0)
            .py(8.0)
            .radius(8.0)
            .focus_inset(p)
            .hover(p.hover)
            .press(p.pressed)
            .on_press(move |s: &mut App, tx: &mut Tx| fill(s, picked.clone(), tx))
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(offer.name.clone()).font(UI_MED).color(p.text).truncate())
                    .child(text(offer.about.clone()).font(UI).color(p.muted).truncate()),
            )
    });
    let none = own.found.as_ref().is_some_and(Vec::is_empty).then(|| {
        text(tr(
            "No service has this name. Paste its address, or ask an agent to find it.",
            "Aucun service ne porte ce nom. Collez son adresse, ou demandez à un agent de le trouver.",
        ))
        .font(UI)
        .color(p.muted)
        .w_full()
        .wrap()
    });
    col().w_full().gap(8.0).child(input).children(rows).children(none)
}

fn folders(p: &Pal, own: &Draft) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let rows = own.folders.iter().enumerate().map(|(at, folder)| {
        let detach = widgets::button(tr("Remove", "Retirer"), ButtonVariant::Ghost)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if let Some(own) = draft(s).filter(|own| at < own.folders.len()) {
                    own.folders.remove(at);
                    own.moved = true;
                    tx.instant();
                }
            })
            .build(kit)
            .key(format!("connection-detach-{at}"));
        let name = text(last(folder).to_owned()).help(folder.clone()).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade();
        row().w_full().center_y().gap(8.0).child(icon(&ic::FOLDER, 15.0).color(p.icon_muted)).child(name).child(detach)
    });
    let add = widgets::button(tr("Choose a folder…", "Choisir un dossier…"), ButtonVariant::Neutral)
        .on_press(add_folder)
        .build(kit)
        .key("connection-folder");
    col().w_full().gap(4.0).children(rows).child(row().child(add))
}

/// The clients there are, and a new one.
fn clients(s: &App, p: &Pal, own: &Draft) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let names = s.kernel.slots.get(&STATE).clients.iter().map(|own| Some(own.name.clone())).collect::<Vec<_>>();
    let known = !names.is_empty();
    let choices = names.into_iter().chain([None]).map(|name| {
        let on = own.client == name;
        let label = name.clone().unwrap_or_else(|| tr("New client", "Nouveau client").to_owned());
        widgets::button(label.clone(), if on { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if let Some(own) = draft(s) {
                    (own.client, own.moved) = (name.clone(), true);
                    own.folders.clear();
                    tx.instant();
                }
            })
            .build(kit)
            .key(format!("connection-client-{label}"))
            .role("radio").checked(on)
    });
    let choices = known.then(|| row().w_full().flex_wrap().gap(6.0).children(choices));
    let hint = tr("Name of the client", "Nom du client");
    let theirs = s.kernel.slots.get(&STATE).clients.iter().find(|one| own.client.as_ref() == Some(&one.name));
    let theirs = theirs.map(|one| {
        let names = one.folders.iter().map(|own| last(own)).collect::<Vec<_>>().join(", ");
        text(format!("{} {names}", tr("Folders:", "Dossiers :"))).font(UI).color(p.muted).w_full().wrap()
    });
    let fresh = own.client.is_none().then(|| {
        let input = TextInput::new(&own.client_name)
            .large()
            .width(None)
            .label(hint)
            .placeholder(hint)
            .selection_style(p.field_selection)
            .on_edit_opt(|s: &mut App| draft(s).map(|own| &mut own.client_name))
            .on_submit(submit)
            .build(kit)
            .key("connection-client");
        col().w_full().gap(8.0).child(input).child(folders(p, own))
    });
    col().w_full().gap(8.0).children(choices).children(theirs).children(fresh)
}

fn reaches(s: &App, p: &Pal, own: &Draft) -> El {
    let choices = [
        (Reach::Everywhere, tr("All my projects", "Tous mes projets"), tr("Except the folders of clients", "Sauf les dossiers de clients")),
        (Reach::Project, tr("Some projects", "Certains projets"), tr("Used there instead of the account for all projects", "Utilisé à la place du compte de tous vos projets")),
        (Reach::Client, tr("A client", "Un client"), tr("Your own accounts are not used in their folders", "Vos propres comptes ne servent pas dans ses dossiers")),
    ];
    let mut list = col().w_full().gap(6.0).role("radiogroup");
    for (reach, title, about) in choices {
        let on = own.reach == reach;
        let dot = el().size(16.0, 16.0).radius(8.0).center().fill(if on { p.text } else { p.bg_base }).box_shadow(Pal::ring_in(if on { p.text } else { p.icon_muted }));
        let dot = dot.children(on.then(|| el().size(6.0, 6.0).radius(3.0).fill(p.bg_base)));
        let words = col().gap(2.0).child(text(title).font(UI_MED).color(p.text)).child(text(about).font(UI).color(p.muted));
        let choice = row()
            .key(format!("connection-reach-{title}"))
            .role("radio")
            .label_static(title)
            .checked(on)
            .w_full()
            .padding(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .fill(if on { p.layer2 } else { rune::Color::TRANSPARENT })
            .box_shadow(Pal::ring_in(if on { p.border } else { p.border_muted }))
            .focus_inset(p)
            .hover(p.layer2)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                let first = s.kernel.slots.get(&STATE).clients.first().map(|own| own.name.clone());
                if let Some(own) = draft(s).filter(|own| own.reach != reach) {
                    (own.reach, own.moved) = (reach, true);
                    own.client = first.filter(|_| reach == Reach::Client);
                    own.folders.clear();
                    tx.instant();
                }
            })
            .child(dot)
            .child(words);
        list = list.child(choice);
        if on {
            let inside = match reach {
                Reach::Everywhere => None,
                Reach::Project => Some(folders(p, own)),
                Reach::Client => Some(clients(s, p, own)),
            };
            list = list.children(inside.map(|own| col().w_full().pl(36.0).py(4.0).child(own)));
        }
    }
    list
}

fn details(s: &App, p: &Pal, own: &Draft) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let hint = tr("For example your name or the client’s", "Par exemple votre nom ou celui du client");
    let title = tr("Whose account is it?", "À qui est ce compte ?");
    let name = TextInput::new(&own.name)
        .large()
        .width(None)
        .label(title)
        .placeholder(hint)
        .selection_style(p.field_selection)
        .on_edit_opt(|s: &mut App| draft(s).map(|own| &mut own.name))
        .on_submit(submit)
        .build(kit)
        .key("connection-name")
        .autofocus();
    let keys = own.keys.iter().enumerate().map(|(at, (need, key))| {
        let hint = match &own.own {
            Some(_) => tr("Leave empty to keep it", "Laisser vide pour ne rien changer"),
            None => tr("Paste here", "À coller ici"),
        };
        let input = TextInput::new(key)
            .secure()
            .large()
            .width(None)
            .label(need.name.clone())
            .placeholder(hint)
            .on_edit_opt(move |s: &mut App| draft(s).and_then(|own| own.keys.get_mut(at)).map(|(_, key)| key))
            .on_submit(submit)
            .build(kit)
            .key(format!("connection-key-{at}"));
        let about = (!need.about.is_empty()).then(|| text(need.about.clone()).font(UI).color(p.muted).w_full().wrap());
        field(p, &need.name, col().w_full().gap(4.0).child(input).children(about))
    });
    // What serves everywhere, clients included, is not placed from here.
    let placed = own.own.as_ref().is_none_or(|own| own.scope != "shared");
    col()
        .w_full()
        .gap(16.0)
        .child(field(p, title, name))
        .children(placed.then(|| field(p, tr("Where is it used?", "Où est-il utilisé ?"), reaches(s, p, own))))
        .children(keys)
}

fn dialog(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(form) = &s.kernel.slots.get(&STATE).form else { return vec![] };
    let p = &crate::palette::pal(s.dark(cx));
    let kit = &opencode_ui::palette::kit(p);
    let save = t!("common.save").to_owned();
    let (title, confirm, inside) = match &form.step {
        Step::Find(own) => (tr("Add a connector", "Ajouter un connecteur").to_owned(), None, offers(p, own)),
        Step::Fill(own) => {
            let name = &own.offer.name;
            let (title, confirm) = match &own.own {
                Some(_) => (format!("{} · {name}", tr("Edit the account", "Modifier le compte")), save),
                None => (
                    format!("{} · {name}", tr("Add an account", "Ajouter un compte")),
                    tr("Connect", "Connecter").to_owned(),
                ),
            };
            (title, Some((confirm, ready(own))), details(s, p, own))
        }
        Step::Remove(own) => {
            let name = format!("{} · {}", own.title, own.label);
            let words = match french() {
                true => format!("Vos agents n’utiliseront plus {name}. Sa connexion et ses clés seront effacées de ce Mac. Rien ne sera supprimé chez {}.", own.title),
                false => format!("Your agents will no longer use {name}. Its sign-in and its keys will be erased from this Mac. Nothing will be deleted at {}.", own.title),
            };
            let title = tr("Remove this account?", "Retirer ce compte ?").to_owned();
            (title, Some((tr("Remove", "Retirer").to_owned(), true)), text(words).font(UI).color(p.muted).w_full().wrap())
        }
    };
    let removing = matches!(form.step, Step::Remove(_));
    let confirm = confirm.map(|(label, ready)| {
        let label = if form.busy { tr("One moment…", "Un instant…").to_owned() } else { label };
        widgets::button(label, if removing { ButtonVariant::Danger } else { ButtonVariant::Contrast })
            .disabled(form.busy || !ready)
            .on_press(submit)
            .build(kit)
            .key("connection-save")
    });
    let cancel = widgets::button(t!("common.cancel"), ButtonVariant::Ghost).on_press(close).build(kit).key("connection-cancel");
    let inside = opencode_ui::scroller::scroller("connection-form").build::<App>(p, col().w_full().shrink().min_h(0.0), col().w_full().padding(1.0).child(inside));
    let card = widgets::dialog_card(p, DialogKind::Form)
        .role("dialog")
        .label(title.clone())
        .key("connection-card")
        .padding(18.0)
        .gap(14.0)
        .modal_tx(true, close)
        .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
        .child(inside)
        .children(form.error.clone().map(|own| text(own).font(UI).color(p.danger).w_full().wrap()))
        .child(row().w_full().gap(8.0).child(spacer()).child(cancel).children(confirm));
    widgets::sized_modal("connection", p, DialogSize::Normal, Fit::Content, widgets::dialog_window(cx, s.effective_zoom()), card)
}
