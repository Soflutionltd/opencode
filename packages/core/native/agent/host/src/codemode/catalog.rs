//! What models are told about the tools they reach through `execute`, and what changed in it.
//! Behaves as `packages/core/src/codemode/catalog.ts` and `instructions.ts`.
use super::{Inventory, Item, expression};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const KEY: &str = "core/codemode";
/// What the list of tools without a signature may take, in tokens.
const BUDGET: usize = 2_000;
/// What the list of namespaces may take, in characters: about 1,200 tokens, however many there are.
const NAMESPACES: usize = 4_800;
const HEADER: &str = "# Code Mode

The tools and namespaces below, and `search`, cannot be called directly: they only work as JavaScript inside `execute`. Every other tool you have is a normal tool call: call it directly, never inside `execute`.

Tools with signatures below are ready to call on `tools` with `await`. For any other tool (standalone tools without signatures, or tools in a namespace) call `search(...)` first and use the exact `path` and `signature` it returns, for example `await tools.github.get_issue({ ... })`. Search before saying you can't do something. Never guess names or arguments.

- search(query: string | {
  query?: string,
  namespace?: string,
  /** @integer @exclusiveMinimum 0 */
  limit?: number,
  /** @integer @minimum 0 */
  offset?: number,
}): {
  items: Array<{
      path: string,
      description: string,
      signature: string,
    }>,
  /** @integer @minimum 0 */
  remaining: number,
  next: {
      /** @integer @minimum 0 */
      offset: number,
    } | null,
}";
const EMPTY: &str = "No Code Mode tools are currently available. Later Code Mode catalog updates may add or remove tools. Do not call `execute` unless there is at least one available Code Mode tool.";
pub const GONE: &str = "The `execute` tool is no longer available. Permitted tools are now available as direct tool calls.";

fn listing(tag: &str, path: &str, head: &str, about: &str, suffix: &str) -> Value {
    let mut lines = about.trim().split('\n');
    let first = lines.next().unwrap_or_default().trim_end();
    let first = match first {
        "" => String::new(),
        first => format!(" // {first}"),
    };
    let mut text = format!("- {head}{first}{suffix}");
    for line in lines {
        text.push('\n');
        text.push_str(format!("  // {line}").trim_end());
    }
    let path = path.split('.').collect::<Vec<_>>();
    if path.len() > 1 {
        text = text
            .split('\n')
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    json!({"_tag":tag,"path":path,"text":text})
}

fn sentence(about: &str) -> &str {
    let first = about.trim().split('\n').next().unwrap_or_default().trim();
    let mut letters = first.char_indices().peekable();
    while let Some((at, letter)) = letters.next() {
        let ends = letters.peek().is_none_or(|(_, next)| next.is_whitespace());
        if matches!(letter, '.' | '!' | '?') && ends {
            return first.get(..=at).unwrap_or(first);
        }
    }
    first
}

/// Which namespaces are listed, and whether with what describes them. All of them as long as they fit,
/// then their names, and then as many names as fit. What is left out is found with `search`.
fn fitting<'a>(inventory: &Inventory, names: &[&'a str]) -> BTreeMap<&'a str, bool> {
    // Those of ArcCode itself tell how to find the others.
    let (own, others) = names
        .iter()
        .partition::<Vec<&str>, _>(|name| inventory.own.contains(**name));
    let bare = |name: &str| format!("- {name}\n").chars().count();
    let full = |name: &str| {
        let about = inventory.about(name).unwrap_or_default();
        format!("- {name} // {about}\n").chars().count()
    };
    let taken: usize = own.iter().map(|name| full(name)).sum();
    let mut left = NAMESPACES.saturating_sub(taken);
    let own = own.into_iter().map(|name| (name, true));
    let mut shown = own.collect::<BTreeMap<_, _>>();
    for name in &others {
        let Some(rest) = left.checked_sub(bare(name)) else {
            return shown;
        };
        left = rest;
        shown.insert(name, false);
    }
    for name in others {
        if let Some(rest) = left.checked_sub(full(name) - bare(name)) {
            left = rest;
            shown.insert(name, true);
        }
    }
    shown
}

/// The tools of no namespace, without their signatures, as far as they fit.
fn others(mut items: Vec<&Item>) -> Vec<Value> {
    if items.is_empty() {
        return vec![];
    }
    items.sort_by_key(|item| item.order);
    let (mut shown, mut total) = (BTreeMap::new(), 0);
    for item in &items {
        let about = match sentence(&item.description) {
            "" => String::new(),
            about => format!(" // {about}"),
        };
        let text = format!("- {}{about}", expression(&item.path));
        total += (text.encode_utf16().count() + 2) / 4;
        if total > BUDGET {
            break;
        }
        shown.insert(&item.path, text);
    }
    let all = shown.len() == items.len();
    let mut blocks = vec![
        json!({"_tag":"other","text":"Other tools (look up the signature with `search(...)` before calling):"}),
    ];
    let shown = shown.into_iter();
    blocks.extend(shown.map(|(path, text)| json!({"_tag":"unlisted","path":[path],"text":text})));
    if !all {
        let text = "More tools aren't listed here: find them with `search(...)`.";
        blocks.push(json!({"_tag":"more","text":text}));
    }
    blocks
}

pub fn build(inventory: &Inventory) -> Value {
    let (alone, grouped) = inventory
        .items
        .iter()
        .partition::<Vec<_>, _>(|item| !item.path.contains('.'));
    let signed =
        |item: &Item| listing("tool", &item.path, &item.signature(), &item.description, "");
    let (pinned, plain) = alone.into_iter().partition::<Vec<_>, _>(|item| item.pinned);
    let mut blocks = pinned.into_iter().map(signed).collect::<Vec<_>>();
    blocks.extend(others(plain));
    let mut namespaces = BTreeMap::<&str, Vec<&Item>>::new();
    for item in grouped {
        let name = item.path.split('.').next().unwrap_or_default();
        namespaces.entry(name).or_default().push(item);
    }
    let names = namespaces.keys().copied().collect::<Vec<_>>();
    let shown = fitting(inventory, &names);
    for (name, items) in namespaces {
        let Some(described) = shown.get(name) else {
            continue;
        };
        let pinned = items.iter().filter(|item| item.pinned).count();
        let more = match pinned {
            0 => "",
            all if all == items.len() => "",
            _ => " (more: search)",
        };
        let about = inventory.about(name).filter(|_| *described);
        let about = about.unwrap_or_default();
        blocks.push(listing("namespace", name, name, about, more));
        let pinned = items.into_iter().filter(|item| item.pinned);
        blocks.extend(pinned.map(signed));
    }
    let hidden = names.len() - shown.len();
    if hidden > 0 {
        let text = format!(
            "- {hidden} more aren't listed here: find their tools with `search(...)`, by the name of the service or what it does."
        );
        blocks.push(json!({"_tag":"rest","text":text}));
    }
    json!({"header":HEADER,"blocks":blocks})
}

fn tag(block: &Value) -> &str {
    block["_tag"].as_str().unwrap_or_default()
}

fn text(block: &Value) -> &str {
    block["text"].as_str().unwrap_or_default()
}

fn path(block: &Value) -> Vec<&str> {
    let own = block["path"].as_array().into_iter().flatten();
    own.filter_map(Value::as_str).collect()
}

fn blocks(catalog: &Value) -> &[Value] {
    catalog["blocks"].as_array().map_or(&[], Vec::as_slice)
}

/// What a block is about, so a later one replaces it.
fn key(block: &Value) -> String {
    match tag(block) {
        own @ ("other" | "more" | "rest") => own.into(),
        "unlisted" => format!("tool:{}", path(block).join(".")),
        own => format!("{own}:{}", path(block).join(".")),
    }
}

fn alone(block: &Value) -> bool {
    !matches!(tag(block), "namespace" | "rest") && path(block).len() < 2
}

fn section(title: &str, body: &str, between: &str, end: &str) -> Option<String> {
    (!body.is_empty()).then(|| format!("{title}{between}{body}{end}"))
}

fn whole(catalog: &Value) -> String {
    if blocks(catalog).is_empty() {
        return EMPTY.into();
    }
    let lines = |own: bool| {
        let all = blocks(catalog).iter().filter(|block| alone(block) == own);
        all.map(text).collect::<Vec<_>>().join("\n")
    };
    let parts = [
        catalog["header"].as_str().map(String::from),
        section("## Tools\n", &lines(true), "\n", ""),
        section(
            "## Namespaces\n\nA namespace is not a tool. Call `search({ namespace })` to find its tools.",
            &lines(false),
            "\n",
            "",
        ),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join("\n\n")
}

fn update(before: &Value, after: &Value) -> Option<String> {
    if blocks(before).is_empty() && blocks(after).is_empty() {
        return None;
    }
    let replaced = format!(
        "Code Mode catalog updated. This catalog replaces the previous one:\n\n{}",
        whole(after)
    );
    // A namespace that is not listed any more is not gone when others took its place.
    let rest = |catalog| {
        let mut all = blocks(catalog).iter();
        all.find(|block| tag(block) == "rest").map(text)
    };
    if blocks(before).is_empty()
        || blocks(after).is_empty()
        || before["header"] != after["header"]
        || rest(before) != rest(after)
    {
        return Some(replaced);
    }
    let known = blocks(before).iter().map(|block| (key(block), text(block)));
    let known = known.collect::<BTreeMap<_, _>>();
    let left = blocks(after).iter().map(key).collect::<BTreeSet<_>>();
    let fresh = blocks(after).iter();
    let fresh = fresh.filter(|block| known.get(&key(block)).copied() != Some(text(block)));
    let fresh = fresh.collect::<Vec<_>>();
    let removed = blocks(before).iter();
    let removed = removed.filter(|block| !left.contains(&key(block)));
    let removed = removed.collect::<Vec<_>>();
    // A namespace is gone, with what is under it, only when its first name is.
    let tops = blocks(after)
        .iter()
        .filter(|block| tag(block) == "namespace");
    let tops = tops.map(|block| path(block)[0]).collect::<BTreeSet<_>>();
    let dropped = removed.iter().filter(|block| tag(block) == "namespace");
    let (kept, gone) = dropped
        .map(|block| path(block))
        .partition::<Vec<_>, _>(|path| tops.contains(path[0]));
    let gone = gone.iter().map(|path| path.join(".")).collect::<Vec<_>>();
    let inside = |path: &str| {
        gone.iter().any(|own| {
            path.strip_prefix(own.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
        })
    };
    let still = removed
        .iter()
        .filter(|block| !inside(&path(block).join(".")));
    let still = still.copied().collect::<Vec<_>>();
    let listed = |wanted: &str| {
        let own = fresh.iter().filter(|block| tag(block) == wanted);
        let own = own.map(|block| {
            let lines = text(block).split('\n');
            let nested = path(block).len() > 1;
            let lines = lines.map(|line| match line.strip_prefix("  ") {
                Some(rest) if nested => rest,
                _ => line,
            });
            lines.collect::<Vec<_>>().join("\n")
        });
        own.collect::<Vec<_>>().join("\n")
    };
    let names = |wanted: &str| {
        let own = still.iter().filter(|block| tag(block) == wanted);
        let own = own.map(|block| expression(&path(block).join(".")));
        own.collect::<Vec<_>>().join(", ")
    };
    let quoted = |names: Vec<String>| {
        let names = names.iter().map(|name| format!("`{name}`"));
        names.collect::<Vec<_>>().join(", ")
    };
    let heading = blocks(after).iter().find(|block| tag(block) == "other");
    let mut parts = vec![
        section(
            "Added or updated tools (replaces any earlier signature):",
            &listed("tool"),
            "\n",
            "",
        ),
        section(
            "Added or updated namespaces (replaces any earlier entry):",
            &listed("namespace"),
            "\n",
            "",
        ),
    ];
    let has = |wanted: &str| still.iter().any(|block| tag(block) == wanted);
    if let Some(heading) = heading {
        let of = |wanted: &'static str| fresh.iter().filter(move |block| tag(block) == wanted);
        let lines = of("unlisted").chain(of("more"));
        let lines = lines.map(|block| text(block)).collect::<Vec<_>>();
        if !lines.is_empty() || of("other").next().is_some() {
            let lines = [&[text(heading)], &lines[..]].concat();
            parts.push(Some(lines.join("\n")));
        }
        if has("more") {
            parts.push(Some("Every other tool is listed now.".into()));
        }
        parts.push(section(
            "No longer listed (search before calling; the tool may be gone):",
            &names("unlisted"),
            " ",
            ".",
        ));
    } else if has("other") {
        parts.push(Some("No other tools are listed now.".into()));
    }
    parts.extend([
        section(
            "Signatures removed (search before calling; the tool may be gone):",
            &names("tool"),
            " ",
            ".",
        ),
        section(
            "Namespaces no longer available (do not call):",
            &quoted(gone.iter().filter(|own| !inside(own)).cloned().collect()),
            " ",
            ".",
        ),
        section(
            "Namespace entries removed (search before calling):",
            &quoted(kept.iter().map(|path| path.join(".")).collect()),
            " ",
            ".",
        ),
    ]);
    let parts = parts.into_iter().flatten().collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    let text = format!("Code Mode catalog updated.\n\n{}", parts.join("\n\n"));
    Some(if text.len() < replaced.len() {
        text
    } else {
        replaced
    })
}

pub fn render(before: Option<&Value>, after: Option<&Value>) -> Option<String> {
    match (before, after) {
        (_, None) => Some(GONE.into()),
        (None, Some(after)) => Some(whole(after)),
        (Some(before), Some(after)) => update(before, after),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As many connectors, with eight tools each.
    fn many(count: usize) -> Inventory {
        let verbs = [
            "list", "get", "create", "update", "delete", "search", "send", "export",
        ];
        let mut inventory = Inventory::default();
        let mut names = vec!["connections".to_owned()];
        names.extend((0..count).map(|at| format!("service-{at:03}")));
        inventory.own.insert("connections".into());
        for name in names {
            for (order, verb) in verbs.iter().enumerate() {
                inventory.items.push(Item {
                    path: format!("{name}.{verb}_records"),
                    id: format!("{name}_{verb}_records"),
                    description: format!("The {verb} tool for records."),
                    input: json!({"type":"object","properties":{"id":{"type":"string"}}}),
                    output: json!({}),
                    pinned: false,
                    order,
                });
            }
            let about = format!("What {name} does for orders and invoices. Account: Example.");
            inventory.about.insert(name, about);
        }
        inventory.items.sort_by(|a, b| a.path.cmp(&b.path));
        inventory
    }

    #[test]
    fn many_connectors_cost_no_more_than_some_and_are_all_found() {
        let sizes = [50, 200, 500, 2_000].map(|count| {
            let inventory = many(count);
            let text = whole(&build(&inventory));
            assert!(text.contains("\n- connections // "), "{count}");
            for at in (0..count).step_by(49) {
                let name = format!("service-{at:03}");
                let query = json!({"query":format!("{name} send records")});
                let found = super::super::search::search(&inventory, &query).unwrap();
                let path = found["items"][0]["path"].as_str().unwrap();
                assert_eq!(path, format!("tools[\"{name}\"].send_records"));
            }
            text.chars().count() - HEADER.chars().count()
        });
        println!("characters of the list: {sizes:?}");
        assert!(sizes.iter().all(|own| *own < NAMESPACES + 300), "{sizes:?}");
    }

    #[test]
    fn the_next_results_are_shortened_and_still_callable() {
        let mut inventory = many(1);
        let note = "What this field is for, in many words. ".repeat(40);
        for item in &mut inventory.items {
            item.input = json!({"type":"object","required":["id"],"properties":{
                "id":{"type":"string","description":note},"draft":{"type":"boolean"}}});
        }
        let listed = json!({"namespace":"service-000"});
        let listed = super::super::search::search(&inventory, &listed).unwrap();
        let told = |at: usize| {
            listed["items"][at]["signature"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert!(told(1).contains("in many words") && !told(2).contains("in many words"));
        assert!(told(2).contains("id: string") && told(2).contains("draft?: boolean"));
        let path = listed["items"][2]["path"].as_str().unwrap();
        assert!(
            listed["items"][2]["description"]
                .as_str()
                .unwrap()
                .contains("search(")
        );
        let whole = super::super::search::search(&inventory, &json!({"query":path})).unwrap();
        assert!(
            whole["items"][0]["signature"]
                .as_str()
                .unwrap()
                .contains("in many words")
        );
    }

    #[test]
    fn a_namespace_left_out_is_not_told_as_gone() {
        let (before, after) = (build(&many(400)), build(&many(401)));
        let text = update(&before, &after).unwrap();
        assert!(text.contains("replaces the previous one") && !text.contains("no longer"));
        assert!(update(&after, &after).is_none());
    }
}
