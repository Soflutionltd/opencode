//! The start of the last reply of several conversations, as plain text, for a list of what to read.
use super::{Failure, Reply, Shared, compare, message, unavailable};
use arccode_server::{Store, messages::Selection};
use axum::{
    Json,
    extract::{Query, State},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// How many conversations one request reads.
const MOST: usize = 50;
const LONGEST: usize = 400;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    /// Their ids, between commas.
    sessions: String,
}

/// The words of a reply without its Markdown: code blocks, titles, lists and emphasis.
fn plain(text: &str) -> String {
    let mut code = false;
    let lines = text.lines().filter(|line| {
        let fence = line.trim_start().starts_with("```");
        code ^= fence;
        !fence && !code && !line.trim_start().starts_with('|')
    });
    let mut words = String::new();
    let marks = lines.map(|line| line.trim().trim_start_matches(['#', '-', '*', '>', ' ']));
    for word in marks.flat_map(str::split_whitespace) {
        if words.len() > LONGEST * 4 {
            break;
        }
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(&word.replace("**", "").replace('`', ""));
    }
    if words.chars().count() > LONGEST {
        words = words.chars().take(LONGEST - 1).chain(['…']).collect();
    }
    words
}

/// Of the last reply of a conversation, if it has one.
pub fn one(db: &mut Store, sid: &str) -> Result<Option<Value>, Failure> {
    let Some(id) = db.last_reply(sid).map_err(|_| unavailable())? else {
        return Ok(None);
    };
    let Some(row) = message::rows(db, Selection::One { id })?.pop() else {
        return Ok(None);
    };
    let reply = message::render(db, row)?;
    let error = &reply["error"];
    // Stopping it is no error.
    let error = match error["type"] == "aborted" {
        true => Value::Null,
        false => error["message"].clone(),
    };
    let text = plain(&compare::words(&reply));
    Ok(Some(json!({"text":text,"error":error})))
}

pub async fn list(State(host): State<Shared>, Query(asked): Query<Asked>) -> Reply {
    let found = host.persist(move |db| {
        let mut found = Map::new();
        let ids = asked.sessions.split(',').filter(|id| !id.is_empty());
        for sid in ids.take(MOST) {
            if let Some(preview) = one(db, sid)? {
                found.insert(sid.to_owned(), preview);
            }
        }
        Ok(found)
    });
    Ok(Json(json!({"data":found.await?})))
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn a_preview_is_plain_text() {
        let text =
            "## Done\n\n- **Two** files in `src`\n```rust\nlet a = 1;\n```\n| a | b |\n\nNext?";
        assert_eq!(plain(text), "Done Two files in src Next?");
        assert_eq!(plain(&"é ".repeat(500)).chars().count(), 400);
        assert_eq!(plain("snake_case stays"), "snake_case stays");
    }
}
