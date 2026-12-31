//! The message the user may want to send next, offered in the composer when they asked for it.
use super::{Reply, Shared, unavailable};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde_json::json;
use std::time::Duration;

/// What each part of the conversation can take of the question. A long answer says at its start
/// what it is about, and at its end what it waits for.
const ASKED: usize = 2_000;
const ANSWER: usize = 8_000;
const LONGEST: usize = 160;
/// The event that ends a reply comes a little before its run is over.
const ENDING: Duration = Duration::from_secs(10);

/// The words to offer, if the reply holds any.
fn offered(reply: &str) -> Option<&str> {
    let line = reply.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_matches(['"', '`', '“', '”']).trim();
    let useful = !line.is_empty()
        && !line.trim_end_matches('.').eq_ignore_ascii_case("none")
        && line.chars().count() <= LONGEST;
    useful.then_some(line)
}

/// A text without its middle when it is longer than `most`.
fn shortened(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return text.to_owned();
    }
    let start = text.chars().take(most / 2).collect::<String>();
    let end = text.chars().skip(count - most / 2).collect::<String>();
    format!("{start}\n[…]\n{end}")
}

/// Only the final answer can invite a reply. Earlier progress and pending decisions are unrelated.
fn recent(first: &str, later: &[(&str, String)]) -> (String, String) {
    let asked = later
        .iter()
        .rfind(|(who, _)| *who == "User")
        .map_or(first, |(_, text)| text.as_str());
    let answer = later.last().map_or("", |(_, text)| text.trim());
    (shortened(asked.trim(), ASKED), shortened(answer, ANSWER))
}

// Match the last actionable sentence. A code example, quote or list of future work is not a request.
fn follow_up(locale: &str, asked: &str, answer: &str) -> Option<&'static str> {
    let mut fence = None;
    let prose = answer
        .lines()
        .map(str::trim)
        .filter(|line| {
            if let Some(marker) = ["```", "~~~"]
                .into_iter()
                .find(|marker| line.starts_with(marker))
            {
                if fence == Some(marker) {
                    fence = None;
                } else if fence.is_none() {
                    fence = Some(marker);
                }
                return false;
            }
            fence.is_none() && !line.starts_with(['>', '|', '`', '«', '"'])
        })
        .collect::<Vec<_>>()
        .join("\n");
    let answer = prose
        .to_lowercase()
        .replace(['*', '_'], "")
        .replace(['\u{a0}', '\u{202f}'], " ")
        .replace('’', "'");
    let line = answer.trim().lines().next_back()?.trim();
    let has = |text: &str, phrases: &[&str]| phrases.iter().any(|phrase| text.contains(phrase));
    let request = asked.to_lowercase().replace('’', "'");
    if has(
        &request,
        &[
            "ne propose rien",
            "pas de suggestion",
            "no suggestions",
            "do not suggest",
        ],
    ) || has(
        line,
        &[
            "en cours",
            "in progress",
            "do not proceed",
            "ne rien faire",
            "rien d'autre à faire",
            "nothing left to do",
        ],
    ) {
        return None;
    }
    let sentences = || {
        answer
            .split(['\n', '.', '!'])
            .map(str::trim)
            .rev()
            .take_while(|s| {
                !has(
                    s,
                    &[
                        "accès rétabli",
                        "accès au dépôt privé rétabli",
                        "blocage levé",
                        "déploiement terminé",
                        "mise en ligne terminée",
                        "déjà publié",
                        "access restored",
                        "deployment complete",
                    ],
                )
            })
    };
    let proposal = sentences().find(|sentence| {
        has(
            sentence,
            &[
                "priorité",
                "mon avis",
                "je recommande",
                "je te recommande",
                "je propose",
                "je commencerais",
                "je garderais",
                "je privilégierais",
                "je choisirais",
                "je partirais",
                "ma recommandation",
                "la meilleure option",
                "i'd choose",
                "i'd use",
                "i would choose",
                "my recommendation",
                "je peux ",
                "prochaine étape",
                "prochaine maquette",
                "il faudrait",
                "je te conseille",
                "je suggère",
                "reste bloqué",
                "est bloqué",
                "i recommend",
                "i propose",
                "i would start",
                "next step",
                "priority",
                "priorities",
                "is blocked",
                "next mockup",
            ],
        )
    });
    let focus = proposal.unwrap_or_default();
    let blocked = sentences().find(|s| has(s, &["bloqué", "bloque ", "blocked", "blocking"]));
    let access = sentences().find(|s| {
        has(
            s,
            &[
                "accès au dépôt",
                "accès au repo",
                "repository access",
                "access to the repository",
                "access to the private repository",
            ],
        )
    });
    let delivery = has(
        focus,
        &[
            "mise en ligne",
            "déploiement",
            "publier",
            "déployer",
            "deploy",
            "release",
            "accès au dépôt",
        ],
    );
    let approved = has(
        &answer,
        &["feu vert est acquis", "déjà autorisé", "already approved"],
    );
    // Older clients omit the locale. French phrasing also disambiguates shared words like “compare”.
    let french = locale
        .split(['-', '_'])
        .next()
        .is_some_and(|lang| lang.eq_ignore_ascii_case("fr"))
        || has(
            focus,
            &[
                "je ",
                "mon avis",
                "prochaine étape",
                "ma recommandation",
                "il faudrait",
            ],
        );
    let localized = |en: &'static str, fr: &'static str| if french { fr } else { en };
    // Keep suggestions declarative or investigative for sensitive operations. Never replay raw output.
    let reply = match line {
        _ if has(line, &[" ou ", " or "]) && line.ends_with('?') => return None,
        _ if line.ends_with('?') && approved => return None,
        "shall i run the tests?" | "should i run the tests?" => {
            localized("Yes, run them", "Lance les tests.")
        }
        "veux-tu que je lance les tests ?" | "je lance les tests ?" | "je lance les tests?" => {
            "Lance les tests."
        }
        _ if line.ends_with('?') && line.starts_with("veux-tu que je détaille") => {
            "Oui, détaille ce point."
        }
        _ if line.ends_with('?') && line.starts_with("would you like me to explain") => localized(
            "Yes, explain that in more detail.",
            "Oui, détaille ce point.",
        ),
        _ if line.ends_with('?') => return None,
        _ if delivery
            && blocked.is_some()
            && access.is_some_and(|s| {
                has(
                    s,
                    &[
                        "rétablir",
                        "restaurer",
                        "refusé",
                        "bloqué",
                        "manque",
                        "retrouver",
                    ],
                )
            }) =>
        {
            if access.is_some_and(|s| s.contains("dépôt privé")) {
                "Qu’est-ce qui bloque encore l’accès au dépôt privé ?"
            } else {
                "Qu’est-ce qui bloque encore l’accès au dépôt ?"
            }
        }
        _ if delivery && blocked.is_some_and(|s| has(s, &["blocked", "blocking"])) => {
            if access.is_some_and(|s| {
                s.contains("private repository") && has(s, &["restore", "denied", "blocked"])
            }) {
                localized(
                    "What’s still blocking access to the private repository?",
                    "Qu’est-ce qui bloque encore l’accès au dépôt privé ?",
                )
            } else {
                localized(
                    "What’s still blocking the deployment?",
                    "Qu’est-ce qui bloque encore la mise en ligne ?",
                )
            }
        }
        _ if delivery && blocked.is_some() => "Qu’est-ce qui bloque encore la mise en ligne ?",
        _ if focus.contains("maquette")
            && !has(focus, &["validée", "terminée", "déjà", "pas de maquette"]) =>
        {
            if has(
                focus,
                &[
                    "sélecteur d'espace",
                    "sélecteur de client",
                    "comptes multiples",
                ],
            ) && focus.contains("client")
            {
                "Montre-moi la maquette avec le sélecteur de client."
            } else if focus.contains("fournisseur") {
                "Montre-moi la maquette des fournisseurs."
            } else {
                "Montre-moi la maquette."
            }
        }
        _ if focus.contains("next mockup")
            && focus.contains("client")
            && has(focus, &["selector", "switcher"]) =>
        {
            localized(
                "Show me the mockup with the client switcher.",
                "Montre-moi la maquette avec le sélecteur de client.",
            )
        }
        _ if focus.contains("next mockup") => {
            localized("Show me the mockup.", "Montre-moi la maquette.")
        }
        _ if has(focus, &["comparer", "comparaison"]) => {
            "Compare les options avec leurs avantages et leurs limites."
        }
        _ if has(focus, &["compare", "comparison"]) => localized(
            "Compare the pros and cons of each option.",
            "Compare les options avec leurs avantages et leurs limites.",
        ),
        _ if has(focus, &["check", "diagnose", "investigate"]) && focus.contains("error") => {
            localized("What’s causing this error?", "D’où vient cette erreur ?")
        }
        _ if has(focus, &["vérifier", "diagnostiquer", "analyser"]) && focus.contains("erreur") => {
            "D’où vient cette erreur ?"
        }
        _ if has(
            &answer,
            &["voici le plan", "here is the plan", "voici mon plan"],
        ) || has(
            &request,
            &["propose-moi un plan", "fais-moi un plan", "give me a plan"],
        ) =>
        {
            return None;
        }
        _ if delivery || approved => return None,
        _ if has(
            focus,
            &[
                "je privilégierais",
                "je choisirais",
                "je partirais",
                "ma recommandation",
                "mon avis",
            ],
        ) && has(&answer, &["risque :", "risques :", "risque de"]) =>
        {
            "Montre-moi sur un exemple comment ta solution évite ce risque."
        }
        _ if !focus.is_empty() && has(&answer, &["risk:", "risks:", "risk of"]) => localized(
            "Show me an example of how your approach avoids that risk.",
            "Montre-moi sur un exemple comment ta solution évite ce risque.",
        ),
        _ if has(
            &answer,
            &[
                "all tests now pass",
                "tests passed",
                "build succeeded",
                "tests réussis",
                "tests passent",
                "compilation réussie",
                "aucun test échoué",
                "0 tests failed",
            ],
        ) =>
        {
            return None;
        }
        _ if has(
            &answer,
            &[
                "tests échoués",
                "tests ont échoué",
                "la compilation a échoué",
            ],
        ) =>
        {
            "Identifie la cause de l’échec et explique comment la corriger."
        }
        _ if has(&answer, &["tests failed", "build failed"]) => localized(
            "Identify the cause of the failure and explain how to fix it.",
            "Identifie la cause de l’échec et explique comment la corriger.",
        ),
        _ if has(
            &answer,
            &["reste à vérifier", "reste à tester", "pas encore testé"],
        ) =>
        {
            "Comment vérifier ce qui reste à tester ?"
        }
        _ if has(
            &answer,
            &[
                "still needs testing",
                "remains to be verified",
                "not yet tested",
            ],
        ) =>
        {
            localized(
                "How can we verify what remains untested?",
                "Comment vérifier ce qui reste à tester ?",
            )
        }
        _ if has(focus, &["prochaine étape", "je peux ", "il faudrait"]) => {
            "Détaille la prochaine étape et les points à vérifier."
        }
        _ if focus.contains("next step") => localized(
            "Walk me through the next step and what to check.",
            "Détaille la prochaine étape et les points à vérifier.",
        ),
        _ if has(
            focus,
            &[
                "je privilégierais",
                "je choisirais",
                "je partirais",
                "ma recommandation",
                "la meilleure option",
                "je te conseille",
                "je suggère",
                "je recommande de ",
                "je te recommande de ",
                "je propose de ",
                "je commencerais par ",
                "je garderais ",
                "les trois priorités",
                "les améliorations que je propose",
            ],
        ) =>
        {
            "Propose-moi un plan pour intégrer tout ça."
        }
        _ if has(
            focus,
            &[
                "i recommend ",
                "i propose ",
                "i would start with ",
                "i'd choose",
                "i'd use",
                "i would choose",
                "my recommendation",
                "my top priorities",
            ],
        ) =>
        {
            localized(
                "Give me a plan for putting this into practice.",
                "Propose-moi un plan pour intégrer tout ça.",
            )
        }
        _ => return None,
    };
    offered(reply).filter(|text| !asked.trim().eq_ignore_ascii_case(text))
}

#[derive(serde::Deserialize)]
pub struct Settings {
    #[serde(default)]
    locale: String,
}

/// No provider, usage accounting or write to the conversation.
pub async fn next(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Query(settings): Query<Settings>,
) -> Reply {
    let nothing = || Ok(Json(json!({"data":null})));
    let host = host.owner(&sid).await?;
    let ending = host.live()?.lock().await.ending(&sid);
    if let Some(mut run) = ending {
        let over = async { while run.changed().await.is_ok() {} };
        if tokio::time::timeout(ENDING, over).await.is_err() {
            return Ok(Json(json!({"data":null,"retry":true})));
        }
    }
    let owner = sid.clone();
    let subject = host.read(move |db| db.exchange(&owner).map_err(|_| unavailable()));
    let Some(subject) = subject.await? else {
        return nothing();
    };
    if subject
        .later
        .last()
        .is_none_or(|(who, text)| *who != "Assistant" || text.trim().is_empty())
    {
        return nothing();
    }
    let (asked, answer) = recent(&subject.first, &subject.later);
    Ok(Json(
        json!({"data":follow_up(&settings.locale, &asked, &answer)}),
    ))
}

#[cfg(test)]
mod tests {
    use super::{ANSWER, ASKED, offered, recent};

    #[test]
    fn a_long_answer_keeps_what_was_asked_its_start_and_its_end() {
        let answer = format!(
            "Here is my plan. {} Nothing is changed yet.",
            "x ".repeat(9_000)
        );
        let later = [
            ("Assistant", "Released.".to_owned()),
            ("User", "Can we sell with it?".to_owned()),
            ("Assistant", answer),
        ];
        let (asked, answer) = recent("Release it", &later);
        let shown = format!("User: {asked}\n\nAssistant: {answer}");
        assert!(!shown.contains("Release it") && !shown.contains("Released."));
        assert!(shown.contains("User: Can we sell with it?\n\nAssistant: Here is my plan."));
        assert!(shown.ends_with("Nothing is changed yet."));
        assert!(shown.chars().count() < ASKED + ANSWER);
        let short = recent("Hello", &[("Assistant", "Hi".to_owned())]);
        assert_eq!(short, ("Hello".into(), "Hi".into()));
    }

    #[test]
    fn recommendations_can_invite_a_plan_without_approving_an_action() {
        let plan = "Propose-moi un plan pour intégrer tout ça.";
        let answer =
            "**Mon avis :** je commencerais par la bibliothèque.\nAucune modification effectuée.";
        assert_eq!(super::follow_up("", "Ton avis ?", answer), Some(plan));
        assert_eq!(super::follow_up("", plan, answer), None);
        assert_eq!(
            super::follow_up("", "Et après ?", "Je lance les tests\u{202f}?"),
            Some("Lance les tests.")
        );
        assert_eq!(
            super::follow_up("", "Et après ?", "Compilation en cours."),
            None
        );
        assert_eq!(
            super::follow_up("", "Et après ?", "Je propose de publier. Tu confirmes ?"),
            None
        );
    }

    #[test]
    fn a_blocker_beats_secondary_work_and_already_granted_approval() {
        assert_eq!(
            super::follow_up(
                "",
                "Status?",
                "Restore access to the private repository. Deployment is blocked."
            ),
            Some("What’s still blocking access to the private repository?")
        );
        assert_eq!(
            super::follow_up(
                "",
                "Status?",
                "The next mockup should include the client selector."
            ),
            Some("Show me the mockup with the client switcher.")
        );
        let answer = "1. Rétablir l’accès au dépôt privé.\n2. Compiler.\nEnsuite :\n- Rapports\n- Statistiques\n**Risques :** le déploiement reste bloqué par les accès techniques.\n**Mon avis :** priorité absolue à la mise en ligne. Ton feu vert est acquis.";
        assert_eq!(
            super::follow_up("", "Où en est le site ?", answer),
            Some("Qu’est-ce qui bloque encore l’accès au dépôt privé ?")
        );
        assert_eq!(super::follow_up("", "Pas de suggestion", answer), None);
        assert_eq!(
            super::follow_up(
                "",
                "Et ensuite ?",
                "Le déploiement est terminé. Rien d’autre à faire."
            ),
            None
        );
    }

    #[test]
    fn the_latest_proposal_survives_examples_and_a_neutral_signoff() {
        let answer = "Je recommande de revoir le menu.\n```text\nJe propose de publier.\n```\nLa prochaine maquette devrait présenter le sélecteur d’espace, la gestion des clients et les comptes multiples.\nJe n’ai rien modifié dans le code pour cette proposition.";
        assert_eq!(
            super::follow_up("", "Comment séparer les comptes ?", answer),
            Some("Montre-moi la maquette avec le sélecteur de client.")
        );
        assert_eq!(
            super::follow_up(
                "",
                "Et ensuite ?",
                "> Je propose de faire une maquette.\nC’est terminé."
            ),
            None
        );
        assert_eq!(
            super::follow_up(
                "",
                "Et ensuite ?",
                "Je propose de comparer les offres.\nLa prochaine étape est de vérifier les erreurs."
            ),
            Some("D’où vient cette erreur ?")
        );
    }

    #[test]
    fn suggestions_follow_the_recommendation_above_the_signoff() {
        assert_eq!(
            super::follow_up("", "Status?", "Tests failed initially. All tests now pass."),
            None
        );
        let answer = "**Mon avis**\nJe privilégierais :\n- Un seul bouton.\n- Réorienter.\n- `/btw` pour les questions.\n**Risque :** demande ambiguë.\nAucune modification de cette interface pour le moment.";
        assert_eq!(
            super::follow_up("", "Fais un audit", answer),
            Some("Montre-moi sur un exemple comment ta solution évite ce risque.")
        );
        assert_eq!(
            super::follow_up("", "Et ensuite ?", "Je propose de comparer les options."),
            Some("Compare les options avec leurs avantages et leurs limites.")
        );
        assert_eq!(
            super::follow_up("", "Status?", "My recommendation is to deploy."),
            None
        );
        assert_eq!(
            super::follow_up("", "Status?", "The build failed."),
            Some("Identify the cause of the failure and explain how to fix it.")
        );
    }

    #[test]
    fn french_suggestions_survive_shared_verbs_and_english_technical_output() {
        let expected = Some("Compare les options avec leurs avantages et leurs limites.");
        for locale in ["fr", "fr-CA", "fr_FR"] {
            assert_eq!(
                super::follow_up(locale, "Ton avis ?", "I recommend a comparison."),
                expected
            );
            assert_eq!(
                super::follow_up(locale, "Bilan ?", "Build failed."),
                Some("Identifie la cause de l’échec et explique comment la corriger.")
            );
        }
        assert_eq!(
            super::follow_up("", "Ton avis ?", "Je propose qu’on compare les options."),
            expected
        );
        assert_eq!(
            super::follow_up("en", "Thoughts?", "I recommend a comparison."),
            Some("Compare the pros and cons of each option.")
        );
    }

    #[test]
    fn only_a_short_message_is_offered() {
        assert_eq!(offered("\n \"Run the tests\"\nmore"), Some("Run the tests"));
        assert_eq!(offered("none."), None);
        assert_eq!(offered("  \n"), None);
        assert_eq!(offered(&"long ".repeat(60)), None);
    }
}
