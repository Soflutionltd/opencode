//! What a code review by the assistant found, shown under the lines it is about.

use opencode_kit::wire_error::WireError;
use opencode_ui::palette::{Elevate as _, Pal};
use rune::{El, TextStyle, Tx, col, el, row, text};
use serde_json::{Value, json};

use crate::{ReviewHost, ReviewJob};

const WORDS: TextStyle = TextStyle::new(13.0, 440.0).lh(18.0).tracking(-0.04);
const LABEL: TextStyle = TextStyle::new(12.0, 530.0).lh(16.0);

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Remark {
    pub id: String,
    pub file: String,
    pub line: u32,
    pub kind: String,
    pub text: String,
}

fn route(sid: &str) -> String {
    format!("/api/experimental/session/{}/review", opencode_search::query::percent_encode(sid))
}

/// Reads the remarks of a session again.
pub fn read(host: &mut dyn ReviewHost, sid: &str) {
    host.spawn_job(ReviewJob::Remarks { session_id: sid.to_owned(), order: None });
}

pub(crate) async fn run(server: &opencode_kit::client::Server, sid: &str, order: Option<(String, Value)>) -> Result<Vec<Remark>, WireError> {
    let route = route(sid);
    if let Some((path, body)) = order {
        let method = if body.is_null() { "DELETE" } else { "POST" };
        server.write(method, &format!("{route}/{path}"), (!body.is_null()).then_some(body)).await?;
    }
    let found = server.write("GET", &route, None).await?;
    let found = found.get("data").unwrap_or(&found);
    let word = |own: &Value, name: &str| own[name].as_str().unwrap_or_default().to_owned();
    let remarks = found["remarks"].as_array().into_iter().flatten().map(|own| Remark {
        id: word(own, "id"),
        file: word(own, "file"),
        line: own["line"].as_u64().and_then(|line| line.try_into().ok()).unwrap_or(1),
        kind: word(own, "kind"),
        text: word(own, "text"),
    });
    Ok(remarks.collect())
}

pub(crate) fn landed(host: &mut dyn ReviewHost, sid: String, asked: bool, result: Result<Vec<Remark>, WireError>) {
    let remarks = match result {
        Ok(remarks) => remarks,
        Err(error) => {
            // A service without reviews has no remarks, which is nothing to tell the user.
            if asked {
                let title = opencode_i18n::t!("rune.review.remark.failed");
                let why = host.format_wire_error(title, &error);
                host.remark_failed(why);
            }
            return;
        }
    };
    if host.review_untracked().remarks.get(&sid).map_or(&[][..], Vec::as_slice) == remarks {
        return;
    }
    let kept = &mut host.review_mut().remarks;
    if remarks.is_empty() { kept.remove(&sid) } else { kept.insert(sid, remarks) };
}

/// The remarks on `path`, by line.
pub fn on<'a>(host: &'a dyn ReviewHost, sid: &str, path: &'a str) -> impl Iterator<Item = &'a Remark> {
    let own = host.review().remarks.get(sid);
    own.into_iter().flatten().filter(move |own| own.file == path)
}

/// The cards of the remarks under one line.
pub fn cards<S: ReviewHost + 'static>(s: &S, p: &Pal, sid: &str, path: &str, line: u32) -> Vec<El> {
    on(s, sid, path).filter(|own| own.line == line).map(|own| card::<S>(p, sid, own)).collect()
}

fn card<S: ReviewHost + 'static>(p: &Pal, sid: &str, own: &Remark) -> El {
    let (color, kind) = match own.kind.as_str() {
        "bug" => (p.danger, opencode_i18n::t!("rune.review.remark.bug")),
        "risk" => (p.warning, opencode_i18n::t!("rune.review.remark.risk")),
        _ => (p.interactive, opencode_i18n::t!("rune.review.remark.suggestion")),
    };
    let button = |key: String, label: &'static str, help: &'static str, order: (String, Value)| {
        let sid = sid.to_owned();
        row().key(key).h(24.0).px(8.0).center().radius(4.0).fill(p.hover).hover_fill(p.pressed)
            .role("button").label(label).help(help)
            .child(text(label).font(LABEL).color(p.text))
            .on_press(move |s: &mut S, _: &mut Tx| {
                s.spawn_job(ReviewJob::Remarks { session_id: sid.clone(), order: Some(order.clone()) });
            })
    };
    let head = row().key("head").gap(6.0).items_center()
        .child(el().key("dot").size(8.0, 8.0).radius(4.0).fill(color))
        .child(text(kind).font(LABEL).color(p.muted));
    let fix = button(
        format!("remark-fix-{}", own.id),
        opencode_i18n::t!("rune.review.remark.fix"),
        opencode_i18n::t!("rune.review.remark.fixHelp"),
        ("fix".to_owned(), json!({"id":own.id})),
    );
    let dismiss = button(
        format!("remark-dismiss-{}", own.id),
        opencode_i18n::t!("rune.review.remark.dismiss"),
        opencode_i18n::t!("rune.review.remark.dismissHelp"),
        (own.id.clone(), Value::Null),
    );
    col().key(format!("remark-{}", own.id)).w_full().max_w(560.0).padding(12.0).gap(8.0).radius(6.0)
        .fill(p.layer1).elevate(p.raised)
        .child(head)
        .child(text(own.text.clone()).key("text").font(WORDS).color(p.text).w_full().wrap_anywhere())
        .child(row().key("actions").gap(6.0).child(fix).child(dismiss))
}
