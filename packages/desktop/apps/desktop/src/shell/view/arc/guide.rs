//! Offline articles shared between the home page and the permission picker.
use super::*;
use opencode_kernel::{AppOverlays, KernelBuilder, OverlayRegistration, Slot};
use opencode_ui::widgets;
use rune::TextEdit;
use rune_kit::{ButtonVariant, TextInput};

const GUIDE: &str = "dialog.arc-guide";
static READER: Slot<Option<Reader>> = Slot::new();
struct Reader {
    topic: usize,
    history: Vec<usize>,
    query: TextEdit,
}

fn articles() -> [Vec<&'static str>; 10] {
    [
        vec![
            tr("Getting started", "Premiers pas"),
            tr("First steps", "Bien démarrer"),
            tr(
                "Use Arc for everyday conversation and ArcCode for development.",
                "Utilisez Arc pour discuter et ArcCode pour développer.",
            ),
            tr("Choose a workspace", "Choisir un espace"),
            tr(
                "Click the name in the top left. Arc uses a separate history without project files, coding tools or project memory.",
                "Cliquez sur le nom en haut à gauche. Arc utilise un historique séparé, sans fichiers, outils de développement ni mémoire du projet.",
            ),
            tr("Set a goal", "Donner un objectif"),
            tr(
                "Describe the result you want. To start with a review, ask for a diagnosis without changes.",
                "Précisez le résultat attendu. Pour une première lecture, demandez un diagnostic sans modification.",
            ),
            tr("Permissions of this computer", "Autorisations de cet ordinateur"),
            tr(
                "The system asks you the first time ArcCode needs the screen, the microphone, your folders or your other apps. Answer all of it at once in Settings › Permissions.",
                "Le système vous demande votre accord la première fois qu’ArcCode a besoin de l’écran, du micro, de vos dossiers ou de vos autres apps. Réglez tout en une fois dans Réglages › Autorisations.",
            ),
        ],
        vec![
            tr("Getting started", "Premiers pas"),
            tr("Projects and folders", "Projets et dossiers"),
            tr(
                "A project groups conversations about the same work.",
                "Un projet regroupe les conversations liées à un même travail.",
            ),
            tr("Active folder", "Dossier actif"),
            tr(
                "Check the working directory before asking for changes. Choose the folder for this chat if your project has several.",
                "Vérifiez le dossier de travail avant de demander une modification. Quand plusieurs dossiers sont associés au projet, indiquez celui qui concerne ce chat.",
            ),
            tr("Find a chat", "Retrouver une discussion"),
            tr(
                "Expand the project in the sidebar. Standalone coding chats appear in Recent.",
                "Dépliez le projet dans la barre latérale. Une conversation sans projet se trouve dans Récents.",
            ),
        ],
        vec![
            tr("Getting started", "Premiers pas"),
            tr("Chats and archives", "Chats et archives"),
            tr(
                "Keep important discussions within reach.",
                "Retrouvez une discussion sans encombrer la barre latérale.",
            ),
            tr("Pin a chat", "Épingler une discussion"),
            tr(
                "In Arc, click Pin next to a chat. In ArcCode, use the chat menu. Each space has its own list.",
                "Dans Arc, cliquez sur Épingler à côté du chat. Dans ArcCode, ouvrez le menu du chat. Chaque espace garde sa propre liste.",
            ),
            tr("Archive or delete", "Archiver ou supprimer"),
            tr(
                "In ArcCode, archive a conversation to recover it later. Deleting a conversation is permanent.",
                "Dans ArcCode, archivez pour retrouver une conversation plus tard. La suppression est définitive.",
            ),
        ],
        vec![
            tr("Agents", "Agents"),
            tr("Permissions", "Autorisations"),
            tr(
                "Choose when ArcCode should request approval below the message field. The choice applies to new requests in this local conversation.",
                "Choisissez quand ArcCode doit demander votre accord. Vous pouvez changer de mode sous la zone de saisie. Ce choix concerne les prochaines demandes de cette conversation locale.",
            ),
            tr("Ask for approval", "Demander l’approbation"),
            tr(
                "Review requests yourself. Previously permitted actions are still available.",
                "ArcCode vous présente les demandes avant d’agir. Vous pouvez les accepter ou les refuser. Les actions déjà autorisées restent possibles.",
            ),
            tr("Protected commands", "Commandes protégées"),
            tr(
                "On Mac, commands and edits run without asking. macOS keeps commands inside the project, without network and without access to your keys. The agent asks to leave this space, for example to install a package or push code, and for sensitive commands such as deleting files.",
                "Sur Mac, les commandes et les modifications s’exécutent sans demander. macOS maintient les commandes dans le projet, sans réseau ni accès à vos clés. L’agent demande votre accord pour en sortir, par exemple pour installer un paquet ou pousser du code, et pour les commandes sensibles comme supprimer des fichiers.",
            ),
            tr("Approve for me", "Approuver à ma place"),
            tr(
                "The agent reads, edits, tests, uses the network and pushes code without asking. You decide on sensitive actions: publishing, deleting for good, losing unsaved work, paying, writing to someone, passwords, access rights, settings of the Mac and changes on a server. When in doubt, ArcCode asks. \"Always allow\" keeps a command for the project, and Settings › Permissions takes it back. In a browser or on a phone, only signing in is checked.",
                "L’agent lit, modifie, teste, utilise Internet et envoie le code sans demander. Vous décidez pour les actions sensibles : publier, supprimer définitivement, perdre du travail non enregistré, payer, écrire à quelqu’un, mots de passe, droits d’accès, réglages du Mac et changements sur un serveur. Dans le doute, ArcCode demande. « Toujours autoriser » retient une commande pour le projet, et Réglages › Autorisations permet de la retirer. Dans un navigateur ou sur un téléphone, seules les connexions sont contrôlées.",
            ),
            tr("Full access", "Accès complet"),
            tr(
                "After confirmation, the agent can work outside the project and access the network without asking each time. Use this for trusted tasks only.",
                "Après confirmation, l’agent peut agir hors du projet et accéder au réseau sans vous redemander votre accord pour chaque action. Réservez ce mode à une tâche de confiance.",
            ),
            tr("Custom", "Personnalisé"),
            tr(
                "Choose allow, ask or deny for edits, commands, external folders and MCP tools. These rules apply to tool requests and do not isolate shell processes.",
                "Autorisez, confirmez ou refusez les modifications, les commandes, les dossiers externes et les outils MCP. Ces règles portent sur les demandes des outils. Elles n’isolent pas les processus lancés par une commande.",
            ),
            tr("Safeguards", "Protections"),
            tr(
                "Mandatory restrictions remain in effect. Switching models does not increase permissions. The access chosen for a conversation is kept when the app restarts.",
                "Les restrictions obligatoires restent prioritaires. Changer de modèle ne donne aucun droit supplémentaire. L’accès choisi pour une conversation est conservé après un redémarrage.",
            ),
            tr(
                "Return to manual approval",
                "Revenir à la validation manuelle",
            ),
            tr(
                "Close help and select Ask for approval below the message field.",
                "Fermez l’aide et sélectionnez Demander l’approbation sous le message.",
            ),
        ],
        vec![
            tr("Agents", "Agents"),
            tr("Rules and hooks", "Règles et hooks"),
            tr(
                "Rules determine whether an action is allowed, requires approval or is denied.",
                "Une règle indique si une action peut être effectuée, doit être confirmée ou doit être refusée.",
            ),
            tr("Priority", "Ordre de priorité"),
            tr(
                "Denials take precedence over confirmation, and confirmation takes precedence over permission.",
                "En cas de conflit, un refus prévaut sur une demande de confirmation, et une demande de confirmation prévaut sur une autorisation.",
            ),
            tr("Check a decision", "Vérifier une décision"),
            tr(
                "In Rules, inspect the history to identify project rules, personal settings and mandatory protections.",
                "Dans Règles, consultez l’historique pour distinguer une décision du projet, une règle générale et une protection obligatoire.",
            ),
        ],
        vec![
            tr("Agents", "Agents"),
            tr("Models and quotas", "Modèles et quotas"),
            tr(
                "Model selection and permissions are independent.",
                "Le modèle choisi et les autorisations sont deux réglages distincts.",
            ),
            tr("Choose a model", "Choisir un modèle"),
            tr(
                "Use the picker below the message. Reasoning levels and speed depend on your provider.",
                "Ouvrez le sélecteur sous le message. Les niveaux de raisonnement et la vitesse dépendent du fournisseur.",
            ),
            tr("Check your quota", "Comprendre le quota"),
            tr(
                "The ring by your profile shows quota when available. A crossed ring means missing information.",
                "Le cercle du profil indique le quota si le fournisseur le communique. Un cercle barré indique une donnée manquante, pas un solde nul.",
            ),
        ],
        vec![
            tr("Tools", "Outils"),
            tr("Extensions and MCP", "Extensions et MCP"),
            tr(
                "Connectors let an agent query services and perform actions.",
                "Les connecteurs permettent à un agent de consulter des services ou d’y effectuer des actions.",
            ),
            tr("Connect", "Connexion"),
            tr(
                "Open MCP in Extensions. Check the service, account and requested permissions before connecting.",
                "Dans Extensions, ouvrez MCP. Vérifiez le service, le compte associé et les droits demandés avant d’autoriser une connexion.",
            ),
            tr("Skills and plugins", "Skills et plug-ins"),
            tr(
                "A skill describes a method. A plugin can bundle skills, tools and rules.",
                "Un skill décrit une méthode de travail. Un plug-in peut regrouper des méthodes, des outils et des règles.",
            ),
        ],
        vec![
            tr("Tools", "Outils"),
            tr("Browser", "Navigateur"),
            tr(
                "An agent can work in the tabs you share.",
                "Un agent peut travailler dans les onglets que vous lui confiez.",
            ),
            tr("Choose a profile", "Choisir le profil"),
            tr(
                "Check the browser and profile before sharing a tab. An open session can grant access to personal accounts.",
                "Vérifiez le navigateur et le profil avant de transmettre un onglet. Une session ouverte peut donner accès à un compte personnel.",
            ),
            tr("Before acting", "Avant une action"),
            tr(
                "Check the destination and content before approving a message or publication.",
                "Vérifiez le destinataire et le contenu avant de confirmer un envoi ou une publication.",
            ),
        ],
        vec![
            tr("Tools", "Outils"),
            tr("Memory", "Mémoire"),
            tr(
                "Keep useful information across development sessions.",
                "Utilisez la mémoire pour conserver les informations utiles d’une session à l’autre.",
            ),
            tr("Project information", "Informations du projet"),
            tr(
                "Keep folder-specific decisions in project memory. Reserve general preferences for information that applies across projects.",
                "Gardez les décisions propres au dossier dans la mémoire du projet. Réservez les préférences générales aux informations utiles dans plusieurs projets.",
            ),
            tr("Sensitive data", "Données sensibles"),
            tr(
                "Keep passwords and keys in a dedicated vault. Never add them to memory.",
                "Conservez les mots de passe et les clés dans un coffre dédié. Ne les ajoutez pas à la mémoire.",
            ),
        ],
        vec![
            tr("Preferences", "Préférences"),
            tr("Language and display", "Langue et affichage"),
            tr(
                "Adapt the interface to your environment.",
                "Adaptez la langue de l’interface à votre environnement.",
            ),
            tr("Use the system language", "Suivre le système"),
            tr(
                "In Settings, open General, then Language. Select System to follow your computer’s language.",
                "Dans les paramètres, ouvrez Général, puis Langue. Sélectionnez Système pour suivre la langue de votre ordinateur.",
            ),
            tr("Choose a language", "Choisir une langue"),
            tr(
                "Choose a language from the list to override automatic detection. This changes the interface.",
                "Sélectionnez une langue dans la liste pour remplacer la détection automatique. Ce réglage concerne l’interface.",
            ),
        ],
    ]
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&READER);
    b.register_overlay(
        OverlayRegistration::<App>::new(GUIDE)
            .with_render(crate::overlays::layer::ACTION_DIALOG, render)
            .with_dismiss(close),
    );
}

pub(crate) fn open(s: &mut App, tx: &mut Tx, topic: usize) {
    *s.kernel.slots.get_mut(&READER) = Some(Reader {
        topic,
        history: vec![],
        query: TextEdit::new(""),
    });
    s.on_overlay_opened(GUIDE, None);
    tx.instant();
}

fn close(s: &mut App, tx: &mut Tx) {
    if s.kernel.slots.get_mut(&READER).take().is_some() {
        s.on_overlay_closed(GUIDE);
        tx.instant();
    }
}

fn visit(s: &mut App, tx: &mut Tx, index: usize) {
    if let Some(reader) = s.kernel.slots.get_mut(&READER) {
        if reader.topic != index {
            reader.history.push(reader.topic);
        }
        reader.topic = index;
        reader.query = TextEdit::new("");
        tx.instant();
    }
}

fn normalized(label: &str) -> String {
    label
        .to_lowercase()
        .replace(['é', 'è', 'ê', 'ë'], "e")
        .replace(['à', 'â'], "a")
        .replace('ç', "c")
        .replace('’', "'")
}

fn render(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(reader) = s.kernel.slots.get(&READER) else {
        return vec![];
    };
    let p = &crate::palette::pal(s.dark(cx));
    let kit = &opencode_ui::palette::kit(p);
    let [width, height] = widgets::dialog_window(cx, s.effective_zoom());
    let topics = articles();
    let title = t!("sidebar.help");
    let query = normalized(reader.query.text.trim());
    let first = topics
        .iter()
        .position(|topic| normalized(&topic.join(" ")).contains(&query));
    let search = tr("Search help", "Rechercher dans l’aide");
    let field = TextInput::new(&reader.query)
        .label(search)
        .placeholder(search)
        .width(None)
        .selection_style(p.field_selection)
        .on_edit_opt(|s: &mut App| {
            s.kernel
                .slots
                .get_mut(&READER)
                .as_mut()
                .map(|r| &mut r.query)
        })
        .on_submit(move |s: &mut App, tx: &mut Tx| {
            if let Some(index) = first {
                visit(s, tx, index);
            }
        })
        .build(kit)
        .key("guide-search");
    let mut list = col().w_full().gap(4.0);
    let mut section = "";
    for (index, article) in topics.iter().enumerate() {
        if !query.is_empty() && !normalized(&article.join(" ")).contains(&query) {
            continue;
        }
        if section != article[0] {
            section = article[0];
            list = list.child(
                col()
                    .pt(14.0)
                    .px(8.0)
                    .child(text(section).font(UI_SMALL).color(p.muted)),
            );
        }
        let name = article[1];
        list = list.child(
            row()
                .key(format!("guide-{index}"))
                .role("button")
                .label_static(name)
                .w_full()
                .padding(8.0)
                .radius(7.0)
                .focus_inset(p)
                .hover(p.hover)
                .fill(if index == reader.topic {
                    p.hover
                } else {
                    Color::TRANSPARENT
                })
                .child(text(name).font(UI).color(p.text).w_full().wrap())
                .on_press(move |s: &mut App, tx: &mut Tx| visit(s, tx, index)),
        );
    }
    if first.is_none() {
        list = list
            .child(
                text(tr("No topics found.", "Aucun sujet trouvé."))
                    .font(UI)
                    .color(p.muted)
                    .wrap(),
            )
            .child(
                widgets::button(
                    tr("Clear search", "Effacer la recherche"),
                    ButtonVariant::Ghost,
                )
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    if let Some(r) = s.kernel.slots.get_mut(&READER) {
                        r.query = TextEdit::new("");
                        tx.instant();
                    }
                })
                .build(kit)
                .key("guide-clear"),
            );
    }
    let article = &topics[reader.topic];
    let mut body = col()
        .w_full()
        .max_w(720.0) // dialog-size: ok
        .gap(10.0)
        .child(text(article[0]).font(UI_SMALL).color(p.muted))
        .child(
            text(if reader.topic == 3 {
                tr("Agent permissions", "Autorisations des agents")
            } else {
                article[1]
            })
            .font(TextStyle::new(25.0, 610.0).lh(32.0))
            .color(p.text)
            .w_full()
            .wrap(),
        )
        .child(text(article[2]).font(UI).color(p.muted).w_full().wrap());
    for pair in article[3..].as_chunks::<2>().0 {
        let heading = if reader.topic == 3 && pair[0] == access::label(s) {
            format!("{}  ·  {}", pair[0], tr("Current mode", "Mode actuel"))
        } else {
            pair[0].to_owned()
        };
        body = body
            .child(
                col().pt(12.0).child(
                    text(heading)
                        .font(UI_MED)
                        .color(if reader.topic == 3 && pair[0] == article[7] {
                            p.danger
                        } else {
                            p.text
                        })
                        .wrap(),
                ),
            )
            .child(text(pair[1]).font(UI).color(p.text).w_full().wrap());
    }
    if system::LISTED && matches!(reader.topic, 0 | 3) {
        let allow = widgets::button(tr("Open the permissions", "Ouvrir les autorisations"), ButtonVariant::Neutral)
            .on_press(|s: &mut App, tx: &mut Tx| {
                close(s, tx);
                s.open_settings();
                crate::settings::pages::open_page(s, Page::Access, tx);
            })
            .build(kit)
            .key("guide-system");
        body = body.child(row().pt(4.0).child(allow));
    }
    let next = if reader.topic == 3 { 4 } else { 3 };
    body = body.child(
        row().pt(12.0).child(
            widgets::button(topics[next][1], ButtonVariant::Ghost)
                .on_press(move |s: &mut App, tx: &mut Tx| visit(s, tx, next))
                .build(kit)
                .key("guide-related"),
        ),
    );
    let nav = col()
        .w((width * 0.32).clamp(145.0, 246.0))
        .h_full()
        .padding(12.0)
        .gap(8.0)
        .fill(p.layer1)
        .child(field)
        .child(opencode_ui::scroller::scroller("guide-list").build::<App>(p, col().w_full().grow(1.0).shrink().min_h(0.0), list));
    let header = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .px(16.0)
        .h(48.0)
        .children((!reader.history.is_empty()).then(|| {
            button(p, "guide-back", t!("desktop.menu.back"))
                .padding(7.0)
                .child(icon(&ic::ARROW_LEFT, 16.0).color(p.text))
                .on_press(|s: &mut App, tx: &mut Tx| {
                    if let Some(r) = s.kernel.slots.get_mut(&READER)
                        && let Some(index) = r.history.pop()
                    {
                        r.topic = index;
                        r.query = TextEdit::new("");
                        tx.instant();
                    }
                })
        }))
        .child(
            text(format!("ArcCode  /  {title}"))
                .font(UI_MED)
                .color(p.text),
        )
        .child(spacer())
        .child(
            button(p, "guide-close", tr("Close help", "Fermer l’aide"))
                .padding(8.0)
                .child(icon(&ic::CLOSE, 16.0).color(p.text))
                .on_press(close),
        );
    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(if width < 650.0 { 14.0 } else { 32.0 })
        .items_center()
        .child(
            opencode_ui::scroller::scroller(format!("guide-page-{}", reader.topic)).build::<App>(
                p,
                col().w_full().grow(1.0).shrink().min_h(0.0),
                row().w_full().justify_center().child(body),
            ),
        );
    vec![
        col()
            .absolute(0.0, 0.0)
            .size(width, height)
            .key("arc-guide")
            .role("dialog")
            .label_static(title)
            .fill(p.bg_base)
            .pt(28.0)
            .modal_tx(true, close)
            .child(header)
            .child(divider(p))
            .child(row().w_full().grow(1.0).min_h(0.0).child(nav).child(main))
            .raise(),
    ]
}
