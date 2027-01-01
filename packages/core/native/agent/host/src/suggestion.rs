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

/// What a suggestion never says for the user, as it cannot be taken back or others see it.
const GRAVE: [&str; 22] = [
    "publi",
    "déplo",
    "deploy",
    "release",
    "mise en ligne",
    "mettre en ligne",
    "production",
    "supprim",
    "effac",
    "vider",
    "delete",
    "remove",
    "erase",
    "wipe",
    "drop ",
    "pay",
    "achet",
    "rembours",
    "refund",
    "révoqu",
    "revoke",
    "force",
];

/// Whether the words agree to something that is not easily undone.
fn grave(text: &str) -> bool {
    let text = text.to_lowercase().replace("publicit", "");
    GRAVE.iter().any(|word| text.contains(word))
}

/// How far from its end an answer still says what it waits for.
const LAST: usize = 14;

/// Whether the words after a recommendation can be said back as they are.
fn plain(words: &str) -> bool {
    let lower = words.to_lowercase();
    let mut all = lower.split_whitespace();
    let first = all.next().unwrap_or_default();
    // One that begins with a pronoun, or speaks of the writer, needs another sentence.
    let verb = ["er", "ir", "re", "ing"]
        .iter()
        .any(|end| first.ends_with(end));
    let person = |word: &str| {
        let word = word.trim_matches(|own: char| !own.is_alphanumeric() && own != '\'');
        [
            "je", "me", "moi", "mon", "ma", "mes", "te", "toi", "vous", "votre", "i", "me", "my",
        ]
        .contains(&word)
            || ["j'", "m'", "t'", "i'"]
                .iter()
                .any(|start| word.starts_with(start))
    };
    verb && !first.starts_with("l'")
        && first.chars().count() > 3
        && lower.split_whitespace().count() > 1
        && !lower.split_whitespace().any(person)
}

/// The words of a recommendation, said by the user.
fn back(words: &str) -> String {
    let words = words.split(' ').map(|word| match word {
        "ton" => "mon",
        "ta" => "ma",
        "tes" | "vos" => "mes",
        "your" => "my",
        word => word,
    });
    words.collect::<Vec<_>>().join(" ")
}

/// The words the user is told to answer with: "reply « go »".
fn dictated<'a>(line: &'a str, lower: &str) -> Option<&'a str> {
    let verbs = [
        "dis",
        "dis-moi",
        "dites",
        "dites-moi",
        "réponds",
        "réponds-moi",
        "répondez",
        "répondez-moi",
        "écris",
        "écris-moi",
        "écrivez",
        "écrivez-moi",
        "envoie",
        "envoyez",
        "attend",
        "say",
        "reply",
        "answer",
    ];
    [('«', '»'), ('"', '"'), ('“', '”')]
        .into_iter()
        .find_map(|(open, close)| {
            lower.match_indices(open).find_map(|(at, mark)| {
                let words = line[at + mark.len()..].split(close).next()?.trim();
                let mut before = lower[..at].split_whitespace().rev().take(3);
                let told = before.any(|word| verbs.contains(&word));
                let fits = !words.is_empty() && words.chars().count() < LONGEST;
                (told && fits).then_some(words)
            })
        })
}

/// "I would finish X first" as what the user agrees to: "finish X first".
fn preferred(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    if lower.len() != line.len() {
        return None;
    }
    let advice = lower.match_indices("je ").find_map(|(at, start)| {
        if lower[..at].ends_with(|own: char| own.is_alphanumeric() || own == '-') {
            return None;
        }
        let rest = &line[at + start.len()..];
        let (verb, rest) = rest.split_once(' ')?;
        if rest.starts_with([':', '?', '!']) {
            return None;
        }
        let verb = match verb.strip_suffix("rais")? {
            "fe" => "faire".to_owned(),
            // These change more than their end, or say no choice.
            stem if stem.contains('è')
                || ["tiend", "viend", "voud", "vaud", "préfére"]
                    .iter()
                    .any(|own| stem.ends_with(own))
                || ["aie", "oie", "uie", "elle", "ette"]
                    .iter()
                    .any(|own| stem.ends_with(own)) =>
            {
                return None;
            }
            stem if stem.ends_with(['e', 'i']) && stem.chars().count() > 3 => format!("{stem}r"),
            stem if stem.ends_with(['d', 't']) => format!("{stem}re"),
            "prévoi" => "prévoir".to_owned(),
            _ => return None,
        };
        Some(format!("{verb} {rest}"))
    });
    let needed = || {
        ["il faut d'abord ", "il faut "].iter().find_map(|start| {
            let at = lower.find(start)?;
            Some(line[at + start.len()..].to_owned())
        })
    };
    let words = advice.or_else(needed)?;
    // The reasons are the writer's.
    let ends = [
        " car ",
        " : ",
        " ; ",
        " (",
        ", ce qui ",
        ", parce ",
        ", pour que ",
        " ?",
    ];
    let end = ends.iter().filter_map(|end| words.find(end)).min();
    let words = &words[..end.unwrap_or(words.len())];
    let words = words
        .trim()
        .trim_end_matches(['.', '!', ','])
        .replacen(" aussi ", " ", 1);
    plain(&words).then_some(words)
}

/// What to answer to "if you agree, I will do it".
fn agreed(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    if lower.len() != line.len() {
        return None;
    }
    let starts = |start: &str| {
        let at = lower.find(start)?;
        let before = &lower[..at];
        let alone = !before.ends_with(|own: char| own.is_alphanumeric());
        // Words that are only quoted wait for nothing.
        let quoted = before.matches('«').count() > before.matches('»').count();
        (alone && !quoted).then_some(at + start.len())
    };
    // What follows is for the writer to do.
    let then = [
        ", je ",
        ", j'",
        ", on ",
        ", i'll ",
        ", i will ",
        ", i can ",
        ", i'd ",
    ];
    let end = then.iter().filter_map(|then| lower.find(then)).min()?;
    let named = [
        ("si tu valides ", "Je valide "),
        ("si vous validez ", "Je valide "),
        ("si tu approuves ", "J'approuve "),
        ("si vous approuvez ", "J'approuve "),
        ("if you approve ", "I approve "),
    ];
    let thing = named.iter().find_map(|(start, lead)| {
        let words = line.get(starts(start)?..end)?.trim();
        let person = ["tu", "te", "toi", "vous", "votre", "moi", "you", "me"];
        let clear = !words.is_empty()
            && !words.contains([',', ':', '(', '«'])
            && !words
                .split(' ')
                .any(|word| person.contains(&word) || ["ou", "or"].contains(&word));
        let fits = lead.len() + words.chars().count() < LONGEST;
        (clear && fits).then(|| format!("{lead}{}.", back(words)))
    });
    if thing.is_some() {
        return thing;
    }
    let french = [
        "si tu valides",
        "si vous validez",
        "si tu confirmes",
        "si vous confirmez",
        "si tu approuves",
        "si vous approuvez",
        "si tu veux",
        "si vous voulez",
        "si vous le souhaitez",
        "si tu le souhaites",
        "si tu es d'accord",
        "si vous êtes d'accord",
        "si c'est bon pour",
    ];
    let before = |start: &&str| starts(start).is_some_and(|at| at <= end);
    // "If this order suits you."
    let suits = [" te convient", " vous convient", " te va", " vous va"];
    let suits = starts("si ").is_some_and(|at| {
        at <= end
            && suits
                .iter()
                .any(|own| lower[..end].ends_with(own) || lower[..end].contains(&format!("{own} ")))
    });
    if suits || french.iter().any(&before) {
        return Some("Oui, vas-y.".into());
    }
    let english = [
        "if you approve",
        "if you agree",
        "if you want",
        "if you'd like",
        "if you confirm",
        "if that works for you",
        "if this works for you",
        "if that suits you",
    ];
    let english = english.iter().any(before);
    english.then(|| "Yes, go ahead.".into())
}

/// The answer the last sentences wait for, in their own words. Nothing when they are not clear.
fn awaited(prose: &str) -> Option<String> {
    let text = prose
        .replace(['*', '_', '`'], "")
        .replace(['\u{a0}', '\u{202f}'], " ")
        .replace('’', "'")
        .replace(". ", ".\n")
        .replace("! ", "!\n");
    let lines = text
        .lines()
        .map(|line| line.trim().trim_start_matches("- "));
    let lines = lines.filter(|line| !line.is_empty()).collect::<Vec<_>>();
    let lines = &lines[lines.len().saturating_sub(LAST)..];
    let asks = lines.last()?.ends_with('?');
    if asks {
        let line = lines.last()?.to_lowercase();
        let starts = [
            "veux-tu que je ",
            "tu veux que je ",
            "voulez-vous que je ",
            "vous voulez que je ",
            "je continue",
            "on continue",
            "je pars sur ",
            "on part sur ",
            "je m'en occupe",
            "je m'y mets",
            "on y va",
            "shall i ",
            "should i ",
            "would you like me to ",
            "do you want me to ",
        ];
        let open = [" ou ", " or ", "quel", "which", "comment", "how"];
        let simple = starts.iter().any(|start| line.starts_with(start))
            && !open.iter().any(|word| line.contains(word))
            && !grave(&line);
        let french = [" je ", " que ", "je ", "on "];
        let french = french.iter().any(|word| line.contains(word));
        let reply = if french {
            "Oui, vas-y."
        } else {
            "Yes, go ahead."
        };
        return simple.then(|| reply.to_owned());
    }
    // What it tells the user to say.
    for line in lines.iter().rev() {
        let lower = line.to_lowercase();
        if lower.len() != line.len() {
            continue;
        }
        if let Some(words) = dictated(line, &lower)
            && !grave(words)
        {
            let mut letters = words.chars();
            let first = letters.next()?.to_uppercase();
            let rest = letters.as_str().trim_end_matches('.');
            let end = if rest.ends_with(['!', '?']) { "" } else { "." };
            return Some(format!("{first}{rest}{end}"));
        }
    }
    let advice = [
        ("je te conseille de ", "D'accord pour "),
        ("je te conseille d'", "D'accord pour "),
        ("je conseille de ", "D'accord pour "),
        ("je conseille d'", "D'accord pour "),
        ("je te recommande de ", "D'accord pour "),
        ("je te recommande d'", "D'accord pour "),
        ("je recommande de ", "D'accord pour "),
        ("je recommande d'", "D'accord pour "),
        ("je te propose de ", "D'accord pour "),
        ("je te propose d'", "D'accord pour "),
        ("je propose de ", "D'accord pour "),
        ("je propose d'", "D'accord pour "),
        ("je vous conseille de ", "D'accord pour "),
        ("je vous conseille d'", "D'accord pour "),
        ("je vous recommande de ", "D'accord pour "),
        ("je vous recommande d'", "D'accord pour "),
        ("je vous propose de ", "D'accord pour "),
        ("je vous propose d'", "D'accord pour "),
        ("je suggère de ", "D'accord pour "),
        ("je suggère d'", "D'accord pour "),
        ("i recommend ", "Go ahead with "),
        ("i'd recommend ", "Go ahead with "),
        ("i suggest ", "Go ahead with "),
        ("i propose ", "Go ahead with "),
    ];
    let listed = [
        "je te conseille ",
        "je te propose ",
        "je te recommande ",
        "je vous conseille ",
        "je vous propose ",
        "je vous recommande ",
        "je conseille ",
        "je propose ",
        "je recommande ",
    ];
    for line in lines.iter().rev().take(3) {
        let lower = line.to_lowercase();
        let done = [
            "dis-moi quand c'est fait",
            "dites-moi quand c'est fait",
            "préviens-moi quand c'est fait",
            "prévenez-moi quand c'est fait",
            " et je m'occupe du reste",
            " et je m'occupe de la suite",
        ];
        if done.iter().any(|start| lower.contains(start)) {
            return Some("C'est fait.".into());
        }
        let done = ["let me know when it's done", "tell me when it's done"];
        if done.iter().any(|start| lower.contains(start)) {
            return Some("It's done.".into());
        }
        let validate = ["si vous validez ", "si tu valides "];
        let told = ["me dire ", "dis-moi ", "dites-moi "];
        let validate = validate.iter().find_map(|start| {
            let at = lower.find(start)?;
            let told = told.iter().any(|told| lower[..at].ends_with(told));
            told.then(|| line.get(at + start.len()..)).flatten()
        });
        if let Some(words) = validate {
            let words = words.trim_end_matches(['.', '!']);
            let clear = words.chars().count() + 12 < LONGEST && !words.contains([':', '(']);
            return (clear && !grave(words)).then(|| format!("Je valide {}.", back(words)));
        }
        if let Some(reply) = agreed(line) {
            return (!grave(line) && !grave(&reply)).then_some(reply);
        }
    }
    let mut options = lines.iter().enumerate().filter(|(_, line)| {
        let line = line.to_lowercase();
        line.contains("(recommandé)") || line.contains("(recommended)")
    });
    if let (Some((at, line)), None) = (options.next(), options.next()) {
        if grave(line) {
            return None;
        }
        // "A. Keep it (recommended)": the letter is a line of its own here.
        let mark = lines[..at].last().and_then(|mark| mark.strip_suffix('.'));
        let mark = mark.filter(|mark| {
            mark.chars().count() == 1 && mark.chars().all(|own| own.is_alphanumeric())
        });
        if let Some(mark) = mark {
            return Some(match line.to_lowercase().contains("(recommandé)") {
                true => format!("Vas-y pour l'option {mark}."),
                false => format!("Go ahead with option {mark}."),
            });
        }
    }
    for line in lines.iter().rev() {
        let lower = line.to_lowercase();
        // The positions below are of the text itself.
        if lower.len() != line.len() {
            continue;
        }
        let direct = advice.iter().find_map(|(start, lead)| {
            lower
                .find(start)
                .map(|at| (&line[at + start.len()..], *lead))
        });
        let list = || {
            let at = listed.iter().find_map(|start| lower.find(start))?;
            let (_, rest) = line[at..].split_once(" : ")?;
            Some((rest, "D'accord pour "))
        };
        let noun = || {
            let start = "je commencerais par ";
            let at = lower.find(start)? + start.len();
            Some((&line[at..], "Commence par "))
        };
        let found = direct.filter(|(words, _)| plain(words));
        let found = found.or_else(|| list().filter(|(words, _)| plain(words)));
        let Some((words, lead)) = found.or_else(noun) else {
            continue;
        };
        // An explanation after the advice is not part of it.
        let words = words
            .split([':', ';', '(', '«', '?'])
            .next()
            .unwrap_or_default();
        let words = words.trim().trim_end_matches(['.', '!', ',']);
        let fits = |text: &str| lead.len() + text.chars().count() < LONGEST;
        let words = match fits(words) {
            true => words,
            false => words.split(", ").next().unwrap_or_default(),
        };
        let count = words.split_whitespace().count();
        if count < 2 || !fits(words) || grave(words) {
            return None;
        }
        return Some(format!("{lead}{}.", back(words)));
    }
    // Under "my opinion", or after it, the first thing to do.
    let opinion = lines.iter().enumerate().rev().find_map(|(at, line)| {
        let line = line.trim_start_matches(['#', ' ']);
        let lower = line.to_lowercase();
        let name = ["mon avis", "ma recommandation"];
        let name = name.iter().find(|name| lower.starts_with(**name))?;
        Some((at, line[name.len()..].trim_matches([' ', ':'])))
    });
    let first = opinion.and_then(|(at, rest)| {
        let mut after = lines[at + 1..].iter().copied();
        match rest {
            "" => after.find(|line| line.contains(char::is_alphabetic)),
            rest => Some(rest),
        }
    });
    let said = opinion.and_then(|(at, rest)| {
        let after = lines[at + 1..].iter().copied();
        std::iter::once(rest).chain(after).find_map(preferred)
    });
    if let Some(words) = said {
        let whole = words.chars().count() + 20 < LONGEST;
        let words = if whole {
            &*words
        } else {
            words.split(", ").next()?
        };
        let short = words.chars().count() + 20 < LONGEST && !grave(words);
        return short.then(|| format!("D'accord pour {}.", back(words)));
    }
    if let Some(line) = first {
        let mut letters = line.chars();
        let start = letters.next()?.to_lowercase();
        let words = format!("{start}{}", letters.as_str());
        let words = words.split([':', ';', '(', '«', ',']).next().unwrap_or("");
        let words = words.trim().trim_end_matches(['.', '!']);
        if plain(words) && !words.contains(" est ") && !words.contains(" sont ") {
            let short = words.chars().count() + 20 < LONGEST && !grave(words);
            return short.then(|| format!("D'accord pour {}.", back(words)));
        }
    }
    let last = lines[lines.len().saturating_sub(3)..]
        .join("\n")
        .to_lowercase();
    if grave(&last) {
        return None;
    }
    let has = |phrases: &[&str]| phrases.iter().any(|phrase| last.contains(phrase));
    if has(&["je le ferais", "je te le conseille", "je le recommande"]) {
        return Some("Vas-y, fais-le.".into());
    }
    if has(&["i would do it", "i'd do it"]) {
        return Some("Go ahead and do it.".into());
    }
    let whole = lines.join("\n").to_lowercase();
    let favors = ["mon avis", "conseille", "recommand", "recommend"];
    let favors = favors.iter().any(|word| whole.contains(word));
    let waits = has(&[
        "choix t'attend",
        "à toi de choisir",
        "j'attends ta réponse",
        "j'attends ton choix",
        "j'attends surtout ta réponse",
    ]);
    if waits && favors {
        return Some("Vas-y avec ce que tu recommandes.".into());
    }
    let waits = has(&["it's your call", "up to you", "waiting for your answer"]);
    (waits && favors).then(|| "Go ahead with what you recommend.".into())
}

// Match the last actionable sentence. A code example, quote or list of future work is not a request.
fn follow_up(locale: &str, asked: &str, answer: &str) -> Option<String> {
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
    let own = awaited(&prose);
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
        _ if line.ends_with('?') => own.as_deref()?,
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
        _ if let Some(own) = &own => own,
        _ if has(
            focus,
            &["je privilégierais", "je choisirais", "je partirais"],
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
        _ => return None,
    };
    offered(reply)
        .filter(|text| !asked.trim().eq_ignore_ascii_case(text))
        .map(str::to_owned)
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
    // The model knows what it waits for. The words are only looked for when it wrote none.
    if let Some(next) = &subject.next {
        let next = offered(next).filter(|next| !grave(next));
        return Ok(Json(json!({"data":next})));
    }
    let (asked, answer) = recent(&subject.first, &subject.later);
    Ok(Json(
        json!({"data":follow_up(&settings.locale, &asked, &answer)}),
    ))
}

#[cfg(test)]
mod tests {
    use super::{ANSWER, ASKED, offered, recent};

    fn follow_up(locale: &str, asked: &str, answer: &str) -> Option<&'static str> {
        super::follow_up(locale, asked, answer).map(|text| &*text.leak())
    }

    #[test]
    fn a_clear_recommendation_is_said_back_in_its_own_words() {
        let cases = [
            (
                "Pour la prochaine version, je te conseille deux améliorations : garder la question exactement telle quelle, sans nouvel appel au modèle, et raccourcir les 23 minutes de compilation.",
                Some(
                    "D'accord pour garder la question exactement telle quelle, sans nouvel appel au modèle, et raccourcir les 23 minutes de compilation.",
                ),
            ),
            (
                "**Ce que je te propose :** reprendre les mots exacts du conseil. Ici, tu aurais lu autre chose.\n## Mon avis\nJe le ferais : une suggestion vague ne sert à rien. Je n'ai rien modifié, le choix t'attend dans « À traiter ».",
                Some("D'accord pour reprendre les mots exacts du conseil."),
            ),
            (
                "Tout est corrigé dans le code. Dis « build » pour les installer.",
                Some("Build."),
            ),
            ("Dis « publie » pour la mettre en ligne.", None),
            (
                "**Mon avis**\n1. Commencer par la recherche dans tout un dossier, le manque le plus utile.\n2. Chercher ensuite ce qui alourdit l'app.\n\nJ'ai mis le choix dans ta page « À faire ». Si tu valides la recherche par dossier, je te présente un plan avant de coder.",
                Some("Je valide la recherche par dossier."),
            ),
            (
                "**Mon avis**\n1. Commencer par la recherche dans tout un dossier, le manque le plus utile.\n2. Laisser de côté le reste.",
                Some("D'accord pour commencer par la recherche dans tout un dossier."),
            ),
            (
                "**Mon avis :** essayez-le. Si le rangement vous convient, je continue avec la colonne de droite.",
                Some("Oui, vas-y."),
            ),
            ("Si tu valides, je le code.", Some("Oui, vas-y.")),
            ("Si tu veux, je peux le publier.", None),
            (
                "Si tu valides la suppression des comptes, je supprime tout.",
                None,
            ),
            ("Si tu changes de modèle, je repars de zéro.", None),
            ("Merci, si tu veux.", None),
            (
                "**Mon avis :** dites oui à Fournisseurs. Pour Arc, je ne ferais que les trois nouveautés.\n\nSi cela vous convient, répondez « vas-y pour Fournisseurs et les trois nouveautés d'Arc ».",
                Some("Vas-y pour Fournisseurs et les trois nouveautés d'Arc."),
            ),
            (
                "Il reste seulement à me dire si vous validez les deux maquettes, Arc et Fournisseurs.",
                Some("Je valide les deux maquettes, Arc et Fournisseurs."),
            ),
            (
                "**Mon avis :** je terminerais d'abord les projets sur Mac puis sur iPhone, ensuite Arc. Windows passerait en dernier.",
                Some(
                    "D'accord pour terminer d'abord les projets sur Mac puis sur iPhone, ensuite Arc.",
                ),
            ),
            (
                "## Mon avis\nTu as raison. Je mettrais l'écran « Aucun signal » avant la musique, car il revient souvent.",
                Some("D'accord pour mettre l'écran « Aucun signal » avant la musique."),
            ),
            ("**Mon avis :** je supprimerais les anciens comptes.", None),
            (
                "**Mon avis :** je ne le présenterais pas comme équivalent.",
                None,
            ),
            ("**Mon avis :** je viendrais avec un câble.", None),
            (
                "**Par quoi on commence ?**\n- **A.** Sauvegarder les deux projets (recommandé)\n- **B.** Terminer l'iPhone",
                Some("Vas-y pour l'option A."),
            ),
            (
                "**Mon avis :** conserver la correction **(recommandé)**.\n\nJe pars sur cette correction ?",
                Some("Oui, vas-y."),
            ),
            (
                "Connecte le compte sur cette télé, et dis-moi quand c'est fait. Je relancerai l'installation.",
                Some("C'est fait."),
            ),
            ("Je peux déjà préparer la question au fiscaliste.", None),
            ("J'ai lu « Si tu valides, je le code » et je cherche.", None),
            (
                "Enregistre-le dans ton coffre. Dis-moi quand c'est fait et je me connecte. La page reste ouverte.",
                Some("C'est fait."),
            ),
            (
                "**Risques :** le périmètre est vaste.\n\n**Mon avis :** commencer par l'audit du projet, sans toucher au moteur.",
                Some("D'accord pour commencer par l'audit du projet."),
            ),
            (
                "**Risques :** aucun.\n\n**Mon avis :** les correctifs sont validés par les tests.",
                None,
            ),
            (
                "Je commencerais par le tableau de conversion, pour lire les premières publicités.",
                Some("Commence par le tableau de conversion, pour lire les premières publicités."),
            ),
            (
                "La version 2 attend toujours votre « build ».",
                Some("Build."),
            ),
            (
                "If you approve the new layout, I'll build it.",
                Some("I approve the new layout."),
            ),
            (
                "Je te conseille de relire ton texte.",
                Some("D'accord pour relire mon texte."),
            ),
            ("Je te conseille de l'ajouter à la prochaine version.", None),
            ("Je te conseille de supprimer les anciens comptes.", None),
            (
                "## Mon avis\nJe le ferais, c'est utile.",
                Some("Vas-y, fais-le."),
            ),
            (
                "## Mon avis\nLa première est plus simple. À toi de choisir.",
                Some("Vas-y avec ce que tu recommandes."),
            ),
            (
                "Veux-tu que je corrige aussi l'iPhone ?",
                Some("Oui, vas-y."),
            ),
            ("Veux-tu que je supprime l'ancien dossier ?", None),
            ("Quelle version veux-tu ?", None),
            (
                "I recommend adding a retry to the upload.",
                Some("Go ahead with adding a retry to the upload."),
            ),
            ("Shall I fix the other page too?", Some("Yes, go ahead.")),
            ("C'est installé et vérifié.", None),
        ];
        for (answer, wanted) in cases {
            assert_eq!(follow_up("", "Et ensuite ?", answer), wanted, "{answer}");
        }
    }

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
        let plan = "Commence par la bibliothèque.";
        let answer =
            "**Mon avis :** je commencerais par la bibliothèque.\nAucune modification effectuée.";
        assert_eq!(follow_up("", "Ton avis ?", answer), Some(plan));
        assert_eq!(follow_up("", plan, answer), None);
        assert_eq!(
            follow_up("", "Et après ?", "Je lance les tests\u{202f}?"),
            Some("Lance les tests.")
        );
        assert_eq!(follow_up("", "Et après ?", "Compilation en cours."), None);
        assert_eq!(
            follow_up("", "Et après ?", "Je propose de publier. Tu confirmes ?"),
            None
        );
    }

    #[test]
    fn a_blocker_beats_secondary_work_and_already_granted_approval() {
        assert_eq!(
            follow_up(
                "",
                "Status?",
                "Restore access to the private repository. Deployment is blocked."
            ),
            Some("What’s still blocking access to the private repository?")
        );
        assert_eq!(
            follow_up(
                "",
                "Status?",
                "The next mockup should include the client selector."
            ),
            Some("Show me the mockup with the client switcher.")
        );
        let answer = "1. Rétablir l’accès au dépôt privé.\n2. Compiler.\nEnsuite :\n- Rapports\n- Statistiques\n**Risques :** le déploiement reste bloqué par les accès techniques.\n**Mon avis :** priorité absolue à la mise en ligne. Ton feu vert est acquis.";
        assert_eq!(
            follow_up("", "Où en est le site ?", answer),
            Some("Qu’est-ce qui bloque encore l’accès au dépôt privé ?")
        );
        assert_eq!(follow_up("", "Pas de suggestion", answer), None);
        assert_eq!(
            follow_up(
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
            follow_up("", "Comment séparer les comptes ?", answer),
            Some("Montre-moi la maquette avec le sélecteur de client.")
        );
        assert_eq!(
            follow_up(
                "",
                "Et ensuite ?",
                "> Je propose de faire une maquette.\nC’est terminé."
            ),
            None
        );
        assert_eq!(
            follow_up(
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
            follow_up("", "Status?", "Tests failed initially. All tests now pass."),
            None
        );
        let answer = "**Mon avis**\nJe privilégierais :\n- Un seul bouton.\n- Réorienter.\n- `/btw` pour les questions.\n**Risque :** demande ambiguë.\nAucune modification de cette interface pour le moment.";
        assert_eq!(
            follow_up("", "Fais un audit", answer),
            Some("Montre-moi sur un exemple comment ta solution évite ce risque.")
        );
        assert_eq!(
            follow_up("", "Et ensuite ?", "Je propose de comparer les options."),
            Some("Compare les options avec leurs avantages et leurs limites.")
        );
        assert_eq!(
            follow_up("", "Status?", "My recommendation is to deploy."),
            None
        );
        assert_eq!(
            follow_up("", "Status?", "The build failed."),
            Some("Identify the cause of the failure and explain how to fix it.")
        );
    }

    #[test]
    fn french_suggestions_survive_shared_verbs_and_english_technical_output() {
        let expected = Some("Compare les options avec leurs avantages et leurs limites.");
        for locale in ["fr", "fr-CA", "fr_FR"] {
            assert_eq!(
                follow_up(locale, "Ton avis ?", "I recommend a comparison."),
                expected
            );
            assert_eq!(
                follow_up(locale, "Bilan ?", "Build failed."),
                Some("Identifie la cause de l’échec et explique comment la corriger.")
            );
        }
        assert_eq!(
            follow_up("", "Ton avis ?", "Je propose qu’on compare les options."),
            expected
        );
        assert_eq!(
            follow_up("en", "Thoughts?", "I recommend a comparison."),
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
