//! What a question says before it asks. The explanation belongs to the conversation, where there is
//! room to read it, and the card keeps the question over its answers.

use std::collections::VecDeque;
use std::rc::Rc;

use opencode_kit::model::ToolPayload;

/// Longer than this, a paragraph gives its last sentence alone to the card.
const SHORT: usize = 240;

/// The explanation and the question of `text`. Either may be all of it, never none of the question.
pub fn split(text: &str) -> (String, String) {
    let text = text.trim();
    let (mut lead, mut asked) = paragraphs(text);
    if asked.len() > SHORT && asked.ends_with('?') {
        let start = [". ", "! ", "? ", " : "]
            .iter()
            .filter_map(|end| asked.rfind(end).map(|at| at + end.len()))
            .filter(|at| asked[*at..].starts_with(|c: char| c.is_uppercase() || c == '«'))
            .max();
        if let Some(at) = start {
            let last = asked.split_off(at);
            lead = [lead.as_str(), asked.trim_end()].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
            asked = last;
        }
    }
    (lead, asked)
}

fn paragraphs(text: &str) -> (String, String) {
    let whole = || (String::new(), text.to_owned());
    // A blank line inside a code block separates nothing.
    if text.contains("```") && text.rsplit("```").next().is_none_or(|after| after.trim().is_empty()) {
        return whole();
    }
    let mut parts = Vec::<String>::new();
    let mut fenced = false;
    for part in text.split("\n\n") {
        match parts.last_mut().filter(|_| fenced) {
            Some(last) => {
                last.push_str("\n\n");
                last.push_str(part);
            }
            None => parts.push(part.to_owned()),
        }
        fenced ^= part.matches("```").count() % 2 == 1;
    }
    parts.retain(|part| !part.trim().is_empty());
    if let [only] = parts.as_slice() {
        return match only.rsplit_once('\n') {
            Some((lead, last)) if last.trim_end().ends_with('?') && !last.trim_start().starts_with(['-', '*']) => {
                (lead.trim().to_owned(), last.trim().to_owned())
            }
            _ => whole(),
        };
    }
    let asks = |part: &String| part.trim_end().trim_end_matches('*').ends_with('?');
    let at = parts.iter().rposition(asks).unwrap_or(parts.len().saturating_sub(1));
    if at >= parts.len() {
        return whole();
    }
    let asked = parts.remove(at);
    (parts.join("\n\n").trim().to_owned(), asked.trim().to_owned())
}

/// Each question of a call, split.
pub(crate) fn of(payload: &ToolPayload) -> Rc<Vec<(String, String)>> {
    type Parts = Rc<Vec<(String, String)>>;
    thread_local! {
        static CACHE: std::cell::RefCell<VecDeque<(u64, Parts)>> = const { std::cell::RefCell::new(VecDeque::new()) };
    }
    let key = payload.summary().input.input_hash;
    crate::tools::fifo_cache(&CACHE, 16, |k| *k == key, || {
        let input = payload.input();
        let questions = input["questions"].as_array().into_iter().flatten();
        (key, Rc::new(questions.filter_map(|own| own["question"].as_str().map(split)).collect()))
    })
}

/// Whether the call explains something the conversation shows.
pub(crate) fn explains(payload: &ToolPayload) -> bool { of(payload).iter().any(|(lead, _)| !lead.is_empty()) }
