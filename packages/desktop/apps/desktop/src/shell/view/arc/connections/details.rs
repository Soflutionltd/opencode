//! The page of one connector: its accounts and how much it serves, then what agents may do with each
//! of its tools. What is decided there counts for all its accounts.
use super::*;
use rune::TextEdit;
use std::collections::BTreeMap;

const TOOLS: &str = "/api/experimental/connectors";
const PICTURE: f32 = 52.0;
/// From how many tools on they can be searched.
const SEVERAL: usize = 8;

pub(super) struct Open {
    connector: String,
    tab: Tab,
    /// Whether the service may know more than what is here.
    stale: bool,
    reading: bool,
    failed: bool,
    found: Option<Found>,
    used: Option<Used>,
    words: TextEdit,
    /// The tool whose details show.
    shown: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Rights,
}

#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Found {
    tools: Vec<Tool>,
    known: Option<Known>,
}

/// What the library says of it.
#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Known {
    about: String,
    official: bool,
    repository: Option<String>,
}

#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Tool {
    name: String,
    title: Option<String>,
    about: Option<String>,
    /// Whether it says that it changes nothing.
    reads: bool,
    fields: Vec<Field>,
    choice: Option<Choice>,
}

#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Field {
    name: String,
    kind: Option<String>,
    about: Option<String>,
    needed: bool,
}

#[derive(Deserialize, Clone, Default)]
#[serde(default)]
struct Used {
    calls: u64,
    failures: u64,
    tool: Option<String>,
}

/// What the user decided. Without it, the mode of the conversation decides.
#[derive(Deserialize, serde::Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Choice {
    Allow,
    Ask,
    Block,
}

const CHOICES: [Option<Choice>; 4] = [Some(Choice::Allow), None, Some(Choice::Ask), Some(Choice::Block)];

fn named(choice: Option<Choice>) -> (&'static str, &'static rune::Icon, &'static str) {
    match choice {
        Some(Choice::Allow) => ("allow", &ic::CIRCLE_CHECK, tr("Always allow", "Toujours autoriser")),
        None => ("auto", &ic::SLIDERS, tr("Follow the mode", "Selon le mode")),
        Some(Choice::Ask) => ("ask", &ic::HELP, tr("Always ask", "Toujours demander")),
        Some(Choice::Block) => ("block", &ic::CIRCLE_BAN_SIGN, tr("Blocked", "Bloqué")),
    }
}

/// `list_projects` as words.
fn words(name: &str) -> String {
    let words = name.split(['_', '-', '.']).filter(|own| !own.is_empty()).collect::<Vec<_>>().join(" ");
    let mut letters = words.chars();
    letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect()
}

fn called(own: &Tool) -> String {
    own.title.clone().filter(|own| !own.trim().is_empty()).unwrap_or_else(|| words(&own.name))
}

fn state(s: &mut App) -> Option<&mut Open> {
    s.kernel.slots.get_mut(&STATE).open.as_mut()
}

fn fresh(connector: String, tab: Tab) -> Open {
    Open { connector, tab, stale: true, reading: false, failed: false, found: None, used: None, words: TextEdit::new(""), shown: None }
}

pub(super) fn open(s: &mut App, connector: String, tx: &mut Tx) {
    s.kernel.slots.get_mut(&STATE).open = Some(fresh(connector, Tab::Overview));
    tx.instant();
    tx.scroll_to_instant("settings", 0.0, 0.0);
}

fn back(s: &mut App, tx: &mut Tx) {
    s.kernel.slots.get_mut(&STATE).open = None;
    tx.instant();
    tx.scroll_to_instant("settings", 0.0, 0.0);
}

#[cfg(feature = "stories")]
pub(super) fn seed(s: &mut App, connector: &str, rights: bool, found: Value, used: Value) {
    let mut own = fresh(connector.into(), if rights { Tab::Rights } else { Tab::Overview });
    own.found = serde_json::from_value(found).ok();
    own.used = serde_json::from_value(used).ok();
    own.shown = rights.then(|| "execute_sql".into());
    s.kernel.slots.get_mut(&STATE).open = Some(own);
}

pub(super) fn refresh(s: &mut App) {
    if s.kernel.slots.untracked(&STATE).open.as_ref().is_some_and(|own| !own.stale)
        && let Some(own) = state(s)
    {
        own.stale = true;
    }
}

/// Reads the open connector, and again when something changed.
pub(super) fn settle(s: &mut App) {
    let wanted = s.kernel.slots.untracked(&STATE).open.as_ref().is_some_and(|own| own.stale && !own.reading);
    if !wanted {
        return;
    }
    let Some(own) = state(s) else { return };
    (own.stale, own.reading) = (false, true);
    let (connector, counted) = (own.connector.clone(), own.used.is_some());
    let path = format!("{TOOLS}/{}", opencode_kit::client::encode_component(&connector));
    let (name, used) = (connector.clone(), format!("{path}/used"));
    s.job_async(move |server| async move {
        let reply = server.get_within(&path, PATIENCE).await.map_err(|why| why.to_string());
        let found = reply.and_then(|own| serde_json::from_value::<Found>(own["data"].clone()).map_err(|why| why.to_string()));
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let Some(own) = state(s).filter(|own| own.connector == connector) else { return };
            (own.reading, own.failed) = (false, found.is_err());
            match found {
                // What was just chosen is on its way, and read again after it.
                Ok(_) if own.stale => {}
                Ok(found) => own.found = Some(found),
                Err(why) => eprintln!("ArcCode: the tools of {connector} could not be read: {why}"),
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
    if counted {
        return;
    }
    s.job_async(move |server| async move {
        let reply = server.get_within(&used, LONGEST).await.ok();
        let used = reply.and_then(|own| serde_json::from_value::<Used>(own["data"].clone()).ok());
        Box::new(move |s: &mut App, tx: &mut Tx| {
            if let Some(own) = state(s).filter(|own| own.connector == name) {
                own.used = used;
                tx.instant();
            }
        }) as crate::jobs::Apply
    });
}

/// Decides about some tools, which the page shows at once.
fn choose(s: &mut App, names: Vec<String>, choice: Option<Choice>, tx: &mut Tx) {
    let Some(own) = state(s) else { return };
    for tool in own.found.iter_mut().flat_map(|own| &mut own.tools).filter(|own| names.contains(&own.name)) {
        tool.choice = choice;
    }
    let path = format!("{TOOLS}/{}", opencode_kit::client::encode_component(&own.connector));
    let tools = names.into_iter().map(|name| (name, choice)).collect::<BTreeMap<_, _>>();
    tx.instant();
    s.job_async(move |server| async move {
        let sent = server.write_within("PATCH", &path, Some(json!({ "tools": tools })), LONGEST).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            if let Err(why) = sent {
                crate::status_toast::fail(s, t!("common.requestFailed"), reason(&why));
            }
            refresh(s);
            tx.instant();
        }) as crate::jobs::Apply
    });
}

/// A conversation where the connector serves, with a first question to send.
fn try_out(s: &mut App, tx: &mut Tx) {
    let state = s.kernel.slots.get(&STATE);
    let Some(open) = &state.open else { return };
    let accounts = state.accounts.iter().flatten().filter(|own| own.connector == open.connector);
    let accounts = accounts.collect::<Vec<_>>();
    let Some(first) = accounts.first() else { return };
    let general = accounts.iter().any(|own| matches!(&*own.scope, "everywhere" | "shared"));
    let folder = accounts.iter().find_map(|own| own.folders.first().cloned()).filter(|_| !general);
    let prompt = match french() {
        true => format!("Que peux-tu faire pour moi avec {} ? Montre-le avec un exemple qui ne modifie rien.", first.title),
        false => format!("What can you do for me with {}? Show it with an example that changes nothing.", first.title),
    };
    if let Some(folder) = folder {
        s.new_session_in(&folder, tx);
        return s.composer.replace_text(prompt);
    }
    let code = projects::local(s) && !spaces::active(s);
    s.job_async(move |server| async move {
        let made = server.scratch(code).await;
        Box::new(move |s: &mut App, tx: &mut Tx| match made {
            Ok(folder) => {
                tx.instant();
                s.new_session_in(&folder, tx);
                s.composer.replace_text(prompt);
            }
            Err(why) => crate::status_toast::failed_wire(s, t!("common.requestFailed"), &why),
        }) as crate::jobs::Apply
    });
}

/// What agents may do with these tools, as a button that opens the choices.
fn picker(p: &Pal, key: &str, whose: &str, tools: &[&Tool]) -> El {
    let first = tools.first().and_then(|own| own.choice);
    let same = tools.iter().all(|own| own.choice == first);
    let (_, glyph, label) = if same { named(first) } else { ("mixed", &ic::OUTLINE_DOTS, tr("Mixed", "Mixte")) };
    let names = tools.iter().map(|own| own.name.clone()).collect::<Vec<_>>();
    let (anchor, title) = (format!("connector-choice-{key}"), whose.to_owned());
    let at = anchor.clone();
    row()
        .key(anchor.clone())
        .role("button")
        .label(format!("{whose} · {label}"))
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .child(icon(glyph, 15.0).color(if same && first == Some(Choice::Block) { p.danger } else { p.icon_muted }))
        .child(text(label).font(UI).color(p.text))
        .child(icon(&ic::CHEVRON_DOWN, 12.0).color(p.icon_muted))
        .menu_button(anchor, move |s: &mut App, tx: &mut Tx| {
            let mut menu = Menu::new(title.clone()).align(Align::End).min_width(210.0);
            for choice in CHOICES {
                let (id, glyph, label) = named(choice);
                menu = menu.item(Item::new(id, label).icon(glyph).radio(same && choice == first));
            }
            let names = names.clone();
            popup::open_drawn(s, menu, at.clone(), tx, move |s: &mut App, picked, tx| {
                let choice = CHOICES.into_iter().find(|own| Some(named(*own).0) == picked);
                if let Some(choice) = choice {
                    choose(s, names, choice, tx);
                }
            });
        })
}

/// What a tool does in full, and what agents give it.
fn inside(p: &Pal, own: &Tool) -> El {
    let quiet = |words: String| text(words).font(UI).color(p.muted).w_full().wrap();
    let fields = own.fields.iter().map(|field| {
        let kind = match field.kind.as_deref() {
            Some("string") => tr("text", "texte"),
            Some("integer" | "number") => tr("number", "nombre"),
            Some("boolean") => tr("yes or no", "oui ou non"),
            Some("array") => tr("list", "liste"),
            Some("object") => tr("details", "détails"),
            _ => tr("value", "valeur"),
        };
        let mut about = vec![kind.to_owned()];
        about.extend(field.needed.then(|| tr("required", "requis").to_owned()));
        let said = field.about.as_deref().map(str::trim).filter(|own| !own.is_empty());
        let said = said.map(|own| quiet(own.to_owned()).max_lines(3));
        col()
            .w_full()
            .gap(2.0)
            .child(row().gap(8.0).child(text(field.name.clone()).font(UI_MED).color(p.text)).child(text(about.join(", ")).font(UI).color(p.muted)))
            .children(said)
    });
    let fields = fields.collect::<Vec<_>>();
    let given = (!fields.is_empty()).then(|| {
        let title = text(tr("What the agent gives it", "Ce que l’agent lui donne")).font(UI_MED).color(p.text);
        col().w_full().gap(8.0).pt(4.0).child(title).children(fields)
    });
    let about = own.about.as_deref().map(str::trim).filter(|own| !own.is_empty());
    col()
        .w_full()
        .pl(24.0)
        .pb(14.0)
        .gap(10.0)
        .children(about.map(|own| quiet(own.to_owned())))
        .child(quiet(format!("{} {}", tr("Name of the tool:", "Nom de l’outil :"), own.name)))
        .children(given)
}

fn tool(p: &Pal, own: &Tool, shown: bool) -> El {
    let (name, title) = (own.name.clone(), called(own));
    let about = own.about.as_deref().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let face = row()
        .key(format!("connector-tool-{name}"))
        .role("button")
        .label(title.clone())
        .expanded(shown)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(6.0)
        .focus_default(p)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if let Some(own) = state(s) {
                own.shown = (own.shown.as_ref() != Some(&name)).then(|| name.clone());
                tx.instant();
            }
        })
        .child(icon(if shown { &ic::CHEVRON_DOWN } else { &ic::CHEVRON_RIGHT }, 14.0).color(p.icon_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.clone()).font(UI_MED).color(p.text).truncate())
                .children((!shown && !about.is_empty()).then(|| text(about).font(UI).color(p.muted).truncate())),
        );
    col()
        .key(format!("connector-tool-row-{}", own.name))
        .w_full()
        .child(row().w_full().gap(12.0).center_y().child(face).child(picker(p, &own.name, &title, &[own])))
        .children(shown.then(|| inside(p, own)))
}

fn group(p: &Pal, key: &str, title: &str, tools: &[&Tool], shown: Option<&str>) -> Option<El> {
    if tools.is_empty() {
        return None;
    }
    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(title.to_owned()).role("heading").level(2).font(UI_MED).color(p.text))
        .child(text(tools.len().to_string()).font(UI).color(p.muted))
        .child(spacer())
        .child(row().pr(16.0).child(picker(p, &format!("all-{key}"), title, tools)));
    let rows = tools.iter().map(|own| tool(p, own, shown == Some(&*own.name))).collect();
    Some(col().w_full().gap(8.0).child(head).child(settings::catalog(p, &format!("connector-tools-{key}"), rows)))
}

fn rights(p: &Pal, open: &Open) -> El {
    let note = |words: &str| text(words.to_owned()).font(UI).color(p.muted).w_full().wrap();
    let Some(found) = &open.found else {
        return note(match open.failed {
            true => tr("The tools could not be read.", "Les outils n’ont pas pu être lus."),
            false => tr("Loading…", "Chargement…"),
        });
    };
    if found.tools.is_empty() {
        return note(tr("Its tools show here once it has connected.", "Ses outils s’afficheront ici dès qu’il se sera connecté."));
    }
    let about = note(tr(
        "Choose what agents can do without asking you. These choices count for all the accounts of this service.",
        "Choisissez ce que les agents peuvent faire sans vous demander. Ces choix valent pour tous les comptes de ce service.",
    ));
    let search = (found.tools.len() > SEVERAL).then(|| {
        let hint = tr("Search for a tool", "Chercher un outil");
        rune_kit::TextInput::new(&open.words)
            .large()
            .width(None)
            .label(hint)
            .placeholder(hint)
            .selection_style(p.field_selection)
            .on_edit_opt(|s: &mut App| state(s).map(|own| &mut own.words))
            .on_change(|_: &mut App, tx: &mut Tx| tx.instant())
            .build(&opencode_ui::palette::kit(p))
            .key("connector-tools-search")
    });
    let sought = open.words.text.to_lowercase();
    let matches = |own: &&Tool| {
        let words = format!("{} {} {}", own.name, called(own), own.about.as_deref().unwrap_or_default()).to_lowercase();
        sought.split_whitespace().all(|word| words.contains(word))
    };
    let (reads, writes): (Vec<_>, Vec<_>) = found.tools.iter().filter(matches).partition(|own| own.reads);
    let none = (reads.is_empty() && writes.is_empty()).then(|| note(tr("Nothing matches.", "Aucun résultat.")));
    let shown = open.shown.as_deref();
    let chosen = [
        (named(Some(Choice::Allow)).2, tr("agents use it without asking", "les agents l’utilisent sans demander")),
        (named(None).2, tr("the mode of the conversation decides", "le mode de la conversation décide")),
        (named(Some(Choice::Ask)).2, tr("asks you every time, even with full access", "vous demande à chaque fois, même en accès complet")),
        (named(Some(Choice::Block)).2, tr("agents do not see it", "les agents ne le voient pas")),
    ];
    let chosen = chosen.map(|(name, about)| {
        row().w_full().gap(6.0).child(text(name).font(UI_MED).color(p.text)).child(text(about).font(UI).color(p.muted).shrink().min_w(0.0).wrap())
    });
    col()
        .w_full()
        .gap(24.0)
        .child(col().w_full().gap(14.0).child(about).child(col().w_full().gap(4.0).children(chosen)).children(search))
        .children(group(p, "read", tr("Read", "Lecture"), &reads, shown))
        .children(group(p, "write", tr("Write and delete", "Écriture et suppression"), &writes, shown))
        .children(none)
}

fn fact(p: &Pal, title: &str, value: El) -> El {
    col().w_full().gap(3.0).child(text(title.to_owned()).font(UI).color(p.muted)).child(value)
}

fn overview(s: &App, p: &Pal, open: &Open, accounts: &[&Account]) -> El {
    let plain = |words: String| text(words).font(UI).color(p.text).w_full().wrap();
    let Some(first) = accounts.first() else { return col() };
    let known = open.found.as_ref().and_then(|own| own.known.as_ref());
    let about = known.map(|own| own.about.clone()).filter(|own| !own.is_empty()).unwrap_or_else(|| first.about.clone());
    let mut rows = accounts.iter().map(|own| account(s, p, own, false, true)).collect::<Vec<_>>();
    let like = (*first).clone();
    let add = widgets::button(tr("Add another account", "Ajouter un autre compte"), ButtonVariant::Neutral)
        .on_press(move |s: &mut App, tx: &mut Tx| form::another(s, &like, tx))
        .build(&opencode_ui::palette::kit(p))
        .key("connector-another");
    rows.push(row().key("connector-more").w_full().py(10.0).child(add));
    let used = open.used.as_ref().map(|own| {
        let figure = |value: String, words: &str| {
            row().grow(1.0).flex_basis(0.0).min_w(0.0).gap(6.0).child(text(value).font(UI_MED).color(p.text).truncate()).child(text(words.to_owned()).font(UI).color(p.muted))
        };
        let plural = |count: u64, one: &'static str, many: &'static str| if count == 1 || (count == 0 && tr("en", "fr") == "fr") { one } else { many };
        let figures = match own.calls {
            0 => row().child(text(tr("Not used yet.", "Pas encore utilisé.")).font(UI).color(p.muted)),
            calls => row()
                .gap(16.0)
                .child(figure(calls.to_string(), plural(calls, tr("use", "utilisation"), tr("uses", "utilisations"))))
                .child(figure(own.failures.to_string(), plural(own.failures, tr("failure", "échec"), tr("failures", "échecs"))))
                .children(own.tool.as_deref().filter(|own| !own.is_empty()).map(|own| figure(words(own), tr("most used", "le plus utilisé")))),
        };
        settings::section(
            p,
            "connector-used",
            Some(tr("Last 30 days", "Ces 30 derniers jours")),
            settings::catalog(p, "connector-figures", vec![figures.w_full().py(12.0)]),
        )
    });
    let place = match (&first.address, &first.program) {
        (Some(address), _) => {
            let host = address.split("//").nth(1).unwrap_or(address).split('/').next().unwrap_or(address);
            (tr("Sends data to", "Envoie des données à"), host.to_owned())
        }
        (None, Some(program)) => (tr("Runs on this Mac", "Tourne sur ce Mac"), program.clone()),
        _ => (tr("Runs on this Mac", "Tourne sur ce Mac"), String::new()),
    };
    let entry = match (first.signs, first.keys.is_empty()) {
        (true, _) => tr("Sign-in, kept on this Mac", "Connexion à votre compte, gardée sur ce Mac"),
        (_, false) => tr("Key kept in the keychain of the Mac", "Clé gardée dans le Trousseau du Mac"),
        _ => tr("No account needed", "Aucun compte nécessaire"),
    };
    let added = accounts.iter().filter_map(|own| own.added).min().and_then(|own| i64::try_from(own).ok());
    let added = added.map(|at| fact(p, tr("Added", "Ajouté"), plain(opencode_i18n::date::format(opencode_i18n::date::Style::MonthDayYear, session_view::turn_errors::moment(rune::LocalTime::at(at * 1000))))));
    let code = known.and_then(|own| own.repository.clone()).map(|own| {
        let link = widgets::button(tr("Source code", "Code source"), ButtonVariant::Neutral)
            .on_press(move |_: &mut App, tx: &mut Tx| {
                crate::open_in::open_external(tx, &format!("https://github.com/{own}"));
            })
            .build(&opencode_ui::palette::kit(p))
            .key("connector-code");
        row().child(link)
    });
    let left = col().grow(1.0).flex_basis(0.0).min_w(0.0).gap(18.0).child(fact(p, place.0, plain(place.1))).children(added);
    let right = col().grow(1.0).flex_basis(0.0).min_w(0.0).gap(18.0).child(fact(p, tr("Access", "Accès"), plain(entry.to_owned()))).children(code);
    col()
        .w_full()
        .gap(28.0)
        .children((!about.is_empty()).then(|| plain(about)))
        .child(settings::section(p, "connector-accounts", Some(tr("Accounts", "Comptes")), settings::catalog(p, "connector-accounts-list", rows)))
        .children(used)
        .child(row().w_full().gap(40.0).child(left).child(right))
}

/// The open connector, or nothing when none is or it is gone.
pub(super) fn page(s: &App, p: &Pal) -> Option<El> {
    let state = s.kernel.slots.get(&STATE);
    let open = state.open.as_ref()?;
    let accounts = state.accounts.iter().flatten().filter(|own| own.connector == open.connector).collect::<Vec<_>>();
    let first = *accounts.first()?;
    let known = open.found.as_ref().and_then(|own| own.known.as_ref());
    let official = known.is_some_and(|own| own.official).then(|| tr("Official", "Officiel").to_owned());
    let count = match accounts.len() {
        1 => first.label.clone(),
        many => format!("{many} {}", tr("accounts", "comptes")),
    };
    let about = official.into_iter().chain([count]).collect::<Vec<_>>().join(" · ");
    let leave = row()
        .key("connector-back")
        .role("button")
        .label_static(tr("Back to the connectors", "Retour aux connecteurs"))
        .self_start()
        .h(28.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(back)
        .child(icon(&ic::ARROW_LEFT, 15.0).color(p.icon_muted))
        .child(text(t!("rune.arc.connections")).font(UI).color(p.muted));
    let test = widgets::button(tr("Try in a conversation", "Essayer dans une conversation"), ButtonVariant::Contrast)
        .on_press(try_out)
        .build(&opencode_ui::palette::kit(p))
        .key("connector-try");
    let names = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(3.0)
        .child(text(first.title.clone()).role("heading").level(1).font(opencode_ui::dialog::TITLE).color(p.text).truncate())
        .child(text(about).font(UI).color(p.muted).truncate());
    let tabs = [(Tab::Overview, "overview", tr("Overview", "Vue d’ensemble")), (Tab::Rights, "rights", tr("Permissions", "Autorisations"))].map(|(tab, key, label)| {
        let on = open.tab == tab;
        let line = el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(1.5).fill(if on { p.text } else { rune::Color::TRANSPARENT });
        row()
            .key(format!("connector-tab-{key}"))
            .role("tab")
            .label_static(label)
            .a11y_selected(on)
            .h(34.0)
            .center_y()
            .focus_default(p)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if let Some(own) = self::state(s) {
                    own.tab = tab;
                    tx.instant();
                }
            })
            .child(text(label).font(if on { UI_MED } else { UI }).color(if on { p.text } else { p.muted }))
            .child(line)
    });
    let header = col()
        .w_full()
        .gap(14.0)
        .child(leave)
        .child(row().w_full().gap(16.0).center_y().child(mark(s, p, first, PICTURE)).child(names).child(test))
        .child(col().w_full().child(row().role("tablist").focus_group().gap(22.0).children(tabs)).child(el().w_full().h(0.5).fill(p.border)));
    let body = match open.tab {
        Tab::Overview => overview(s, p, open, &accounts),
        Tab::Rights => rights(p, open),
    };
    Some(settings::page(p, "settings-connector-page", header, body))
}
