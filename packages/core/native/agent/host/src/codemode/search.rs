//! Finds tools by words, as `packages/codemode/src/codemode/tool-runtime.ts` ranks them.
use super::{Inventory, Item, expression};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::LazyLock,
};

/// How many answer words. Without any, the tools of a namespace are listed.
const FOUND: usize = 5;
const LISTED: usize = 10;
/// The weight of a word in the name, the namespace, the description, what describes the namespace
/// and the names of the parameters.
const WEIGHTS: [f64; 5] = [3.0, 2.0, 1.0, 0.4, 0.3];
const K1: f64 = 1.2;
const LENGTH: f64 = 0.75;
/// "users" prefers `list_users` over `list_user_groups`.
const BREVITY: f64 = 0.5;
/// A long word also finds longer ones it starts.
const PREFIX: f64 = 0.3;

fn split(text: &str) -> Vec<String> {
    let mut spaced = String::with_capacity(text.len() + 8);
    let mut before = ' ';
    for letter in text.chars() {
        if letter.is_ascii_uppercase() && (before.is_ascii_lowercase() || before.is_ascii_digit()) {
            spaced.push(' ');
        }
        spaced.push(letter);
        before = letter;
    }
    let lower = spaced.to_lowercase();
    let words = lower.split(|letter: char| !letter.is_alphanumeric());
    words
        .filter(|word| !word.is_empty())
        .map(String::from)
        .collect()
}

/// Without a plural's ending.
fn stem(word: String) -> String {
    let ends = |list: &[&str]| list.iter().any(|end| word.ends_with(end));
    let cut = |size: usize| word.get(..word.len() - size).unwrap_or(&word).to_owned();
    if word.len() > 4 && word.ends_with("ies") {
        return cut(3) + "y";
    }
    if word.len() > 4 && ends(&["sses", "shes", "ches", "xes", "zes", "uses"]) {
        return cut(2);
    }
    if word.len() > 2 && word.ends_with('s') && !ends(&["ss", "us", "is"]) {
        return cut(1);
    }
    word
}

/// Its words, and each camelCase one whole.
fn words(text: &str) -> Vec<String> {
    static WHOLE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new("[A-Za-z0-9]*[a-z0-9][A-Z][A-Za-z0-9]*").ok());
    let whole = WHOLE.iter().flat_map(|own| own.find_iter(text));
    let whole = whole.map(|own| own.as_str().to_lowercase());
    split(text).into_iter().chain(whole).map(stem).collect()
}

/// For each word, the tools that have it and how much it counts for them.
pub struct Index {
    postings: BTreeMap<String, Vec<(usize, f64)>>,
    lengths: Vec<usize>,
}

impl Index {
    pub fn new(inventory: &Inventory) -> Self {
        let mut known = HashMap::new();
        let mut read = |text: &str| {
            let own = known.entry(text.to_owned());
            own.or_insert_with(|| words(text)).clone()
        };
        let mut texts = Vec::with_capacity(inventory.items.len());
        let mut lengths = Vec::with_capacity(inventory.items.len());
        for item in &inventory.items {
            let (above, name) = item.path.rsplit_once('.').unwrap_or(("", &item.path));
            lengths.push(split(name).len().max(1));
            let about = inventory.about(above);
            let fields = super::schema::fields(&item.input);
            texts.push([
                read(name),
                read(above),
                read(&item.description),
                read(about.unwrap_or_default()),
                fields.iter().flat_map(|own| read(own)).collect(),
            ]);
        }
        let average = [0, 1, 2, 3, 4].map(|field| {
            let total: usize = texts.iter().map(|own: &[Vec<_>; 5]| own[field].len()).sum();
            let average = total as f64 / texts.len().max(1) as f64;
            if average == 0.0 { 1.0 } else { average }
        });
        let mut postings = BTreeMap::<String, Vec<(usize, f64)>>::new();
        for (at, own) in texts.iter().enumerate() {
            let mut weights = BTreeMap::new();
            for (field, words) in own.iter().enumerate() {
                let length = words.len() as f64 / average[field];
                let weight = WEIGHTS[field] / (1.0 - LENGTH + LENGTH * length);
                for word in words {
                    *weights.entry(word).or_insert(0.0) += weight;
                }
            }
            for (word, weight) in weights {
                postings.entry(word.clone()).or_default().push((at, weight));
            }
        }
        Self { postings, lengths }
    }

    /// The positions of those allowed, the best first.
    fn rank(&self, items: &[Item], allowed: &[usize], query: &str) -> Vec<usize> {
        let terms = words(query);
        if terms.is_empty() {
            return allowed.to_vec();
        }
        let allowed = allowed.iter().copied().collect::<BTreeSet<_>>();
        let mut scores = BTreeMap::new();
        for term in terms {
            let mut best = BTreeMap::<usize, f64>::new();
            let longer = self.postings.range(term.clone()..);
            let longer = longer.take_while(|(word, _)| word.starts_with(&term));
            for (word, posting) in longer {
                let factor = match *word == term {
                    true => 1.0,
                    false if term.len() < 4 => continue,
                    false => PREFIX,
                };
                let (all, own) = (self.lengths.len() as f64, posting.len() as f64);
                let rare = (1.0 + (all - own + 0.5) / (own + 0.5)).ln();
                for (at, weight) in posting {
                    if allowed.contains(at) {
                        let score = factor * rare * weight * (K1 + 1.0) / (weight + K1);
                        let known = best.entry(*at).or_default();
                        *known = known.max(score);
                    }
                }
            }
            for (at, score) in best {
                *scores.entry(at).or_insert(0.0) += score;
            }
        }
        let mut ranked = scores
            .into_iter()
            .map(|(at, score)| (at, score * (1.0 + BREVITY / self.lengths[at] as f64)))
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| {
            let path = || items[a.0].path.cmp(&items[b.0].path);
            b.1.total_cmp(&a.1).then_with(path)
        });
        ranked.into_iter().map(|(at, _)| at).collect()
    }
}

/// The most a server can say about itself here, in characters.
const GUIDE: usize = 3_000;

#[derive(Deserialize)]
struct Input {
    query: Option<String>,
    namespace: Option<String>,
    limit: Option<std::num::NonZeroUsize>,
    offset: Option<usize>,
}

fn show(item: &Item) -> Value {
    let (path, description) = (expression(&item.path), &item.description);
    json!({"path":path,"description":description,"signature":item.signature()})
}

/// How many of the best results are told in full, and from what size the next ones are shortened.
const WHOLE: usize = 2;
const LONG: usize = 900;
const GIST: usize = 240;

/// A less likely result. Its types stay complete, so that it can be called as it is.
fn brief(item: &Item) -> Value {
    let whole = show(item);
    let length = |key: &str| whole[key].as_str().map_or(0, |text| text.chars().count());
    if length("description") + length("signature") <= LONG {
        return whole;
    }
    let path = expression(&item.path);
    let mut gist = item.description.chars().take(GIST).collect::<String>();
    if gist.len() < item.description.len() {
        gist.push('…');
    }
    let more = format!("(shortened, in full with search({}))", json!(path));
    let input = match super::schema::compact(&item.input) {
        own if own == "{}" => String::new(),
        own => own,
    };
    let output = super::schema::compact(&item.output);
    let signature = format!("{path}({input}): Promise<{output}>");
    json!({"path":path,"description":format!("{gist} {more}").trim_start(),"signature":signature})
}

fn within(path: &str, namespace: &str) -> bool {
    path.strip_prefix(namespace)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// What `search` answers, or why it cannot.
pub fn search(inventory: &Inventory, input: &Value) -> Result<Value, String> {
    let input = Input::deserialize(input).map_err(|error| error.to_string())?;
    let items = &inventory.items;
    let mut namespace = input.namespace.as_deref();
    if let Some(own) = namespace
        && !items.iter().any(|item| item.path.starts_with("tools."))
    {
        namespace = (own != "tools").then(|| own.strip_prefix("tools.").unwrap_or(own));
    }
    let scope = |item: &Item| namespace.is_none_or(|own| within(&item.path, own));
    let query = input.query.as_deref().unwrap_or_default().trim();
    let path = query.strip_prefix("tools.").unwrap_or(query);
    let exact = items
        .iter()
        .find(|item| (item.path == path || expression(&item.path) == query) && scope(item));
    if let Some(item) = exact.filter(|_| !path.is_empty()) {
        return Ok(json!({"items":[show(item)],"remaining":0,"next":null}));
    }
    let allowed = (0..items.len()).filter(|at| scope(&items[*at]));
    let ranked = inventory
        .index()
        .rank(items, &allowed.collect::<Vec<_>>(), path);
    let offset = input.offset.unwrap_or_default();
    let usual = if path.is_empty() { LISTED } else { FOUND };
    let limit = input.limit.map_or(usual, std::num::NonZeroUsize::get);
    let shown = ranked.iter().skip(offset).take(limit);
    let shown = shown.enumerate().map(|(at, own)| match at {
        0..WHOLE => show(&items[*own]),
        _ => brief(&items[*own]),
    });
    let shown = shown.collect::<Vec<_>>();
    let end = offset.saturating_add(shown.len());
    let remaining = ranked.len().saturating_sub(end);
    let next = (remaining > 0).then(|| json!({"offset":end}));
    let mut found = json!({"items":shown,"remaining":remaining,"next":next});
    if query.is_empty()
        && offset == 0
        && let Some(guide) = namespace.and_then(|own| inventory.guides.get(own))
    {
        found["guide"] = json!(guide.chars().take(GUIDE).collect::<String>());
    }
    Ok(found)
}

/// Why a path cannot be called, and what to do instead.
pub fn missing(inventory: &Inventory, path: &str) -> (String, String) {
    let items = &inventory.items;
    let search = || "Use search to find available tools.".to_owned();
    let under = |own: &str| {
        let own = format!("{own}.");
        let all = (0..items.len()).filter(|at| items[*at].path.starts_with(&own));
        all.collect::<Vec<_>>()
    };
    let children = under(path);
    if children.is_empty() {
        let (scope, words) = match path.split_once('.') {
            Some((first, rest)) if !under(first).is_empty() => {
                (under(first), rest.replace('.', " "))
            }
            _ => ((0..items.len()).collect(), path.to_owned()),
        };
        let ranked = inventory.index().rank(items, &scope, &words);
        let closest = ranked.first().map(|at| expression(&items[*at].path));
        let text = match closest {
            None => format!("Unknown tool '{path}'."),
            Some(own) => {
                let tried = if own == path {
                    expression(path)
                } else {
                    path.into()
                };
                format!("Unknown tool '{tried}'. Did you mean {own}?")
            }
        };
        return (text, search());
    }
    let last = path.rsplit('.').next().unwrap_or(path);
    let mut ranked = inventory.index().rank(items, &children, last);
    let rest = children.iter().filter(|at| !ranked.contains(at));
    let rest = rest.copied().collect::<Vec<_>>();
    ranked.extend(rest);
    let shown = ranked.iter().take(3);
    let shown = shown.map(|at| expression(&items[*at].path));
    let shown = shown.collect::<Vec<_>>();
    let list = match shown.as_slice() {
        [one] => one.clone(),
        [one, two] => format!("{one} or {two}"),
        _ => format!("{}, or {}", shown[..2].join(", "), shown[2]),
    };
    let text = format!("Tool '{path}' is not callable, it is a namespace. Did you mean {list}?");
    let more = children.len() - shown.len();
    if more == 0 {
        return (text, search());
    }
    let name = json!(path);
    let hint =
        format!("{more} more under '{path}'. Use search({{ namespace: {name} }}) to list them.");
    (text, hint)
}
