//! What can be done with one change shown in the review: undo it in the file, or keep it, which
//! puts it in the next commit.

use opencode_code_view::notes::Block;
use opencode_kit::wire_error::WireError;
use opencode_ui::palette::Pal;
use opencode_ui::style::hover_reveal;
use rune::{El, Icon, Tx, icon, row};
use serde_json::{Value, json};

use crate::{ChangeMode, ReviewHost, ReviewJob, refresh};

static UNDO: Icon = Icon {
    name: "change-undo",
    view: 16.0,
    body: r#"<path d="M5.5 3L2.5 6L5.5 9M3 6H9.5C11.7 6 13.5 7.6 13.5 9.75C13.5 11.9 11.7 13.5 9.5 13.5H6.5" stroke="currentColor" fill="none"/>"#,
};
static KEEP: Icon = Icon {
    name: "change-keep",
    view: 16.0,
    body: r#"<path d="M3 8.5L6.5 12L13 4.5" stroke="currentColor" fill="none"/>"#,
};

/// A change that was undone, and what brings it back.
#[derive(Clone, Debug)]
pub struct Taken {
    pub session: String,
    pub directory: String,
    pub order: Value,
}

/// The two buttons at the end of a change's first row. A kept change shows its sign all the time.
pub fn actions<S: ReviewHost + 'static>(s: &S, p: &Pal, sid: &str, path: &str, block: &dyn Fn() -> Option<Block>) -> Option<El> {
    let base = s.live_server().map(|own| own.base.as_str())?;
    let shown = s.review().session_for(sid, Some(base))?;
    // Other comparisons hold what is already committed.
    if shown.mode != ChangeMode::Git {
        return None;
    }
    let block = block()?;
    let file = shown.tree.get(path)?.data.as_ref()?;
    let kept = file.kept.contains(&block);
    let button = |key: &'static str, mark: &'static Icon, label: &'static str, color, action: &'static str| {
        let (sid, path) = (sid.to_owned(), path.to_owned());
        let sign = icon(mark, 14.0).color(color);
        row().key(key).size(20.0, 20.0).center().radius(4.0).fill(p.bg_base).hover_fill(p.hover)
            .role("button").label(label).help(label).child(sign)
            .on_press(move |s: &mut S, _: &mut Tx| {
                send(s, &sid, json!({"action":action,"file":path,"block":block}));
            })
    };
    let undo = button("change-undo", &UNDO, opencode_i18n::t!("rune.review.change.undo"), p.muted, "undo");
    let keep = match kept {
        true => button("change-keep", &KEEP, opencode_i18n::t!("rune.review.change.release"), p.success, "release"),
        false => button("change-keep", &KEEP, opencode_i18n::t!("rune.review.change.keep"), p.muted, "keep"),
    };
    let keep = if kept { keep } else { hover_reveal(keep) };
    Some(row().key("change-actions").gap(2.0).child(hover_reveal(undo)).child(keep))
}

fn send(host: &mut dyn ReviewHost, sid: &str, order: Value) {
    let Some(directory) = host.session_directory(sid).map(str::to_owned) else { return };
    host.spawn_job(ReviewJob::Change { session_id: sid.to_owned(), directory, order });
}

/// Puts back what an undo took.
pub fn bring_back(host: &mut dyn ReviewHost, taken: Taken) {
    let Taken { session, directory, order } = taken;
    host.spawn_job(ReviewJob::Change { session_id: session, directory, order });
}

pub(crate) fn done(host: &mut dyn ReviewHost, session: String, directory: String, order: &Value, result: Result<Value, WireError>) {
    refresh(host, &session);
    match result {
        Err(error) => {
            let why = host.format_wire_error(opencode_i18n::t!("rune.review.change.failed"), &error);
            host.change_failed(why);
        }
        Ok(told) if order["action"] == "undo" => {
            let told = told.get("data").unwrap_or(&told);
            let order = json!({"action":"restore","file":order["file"],"patch":told["patch"],"state":told["state"],"kept":told["kept"]});
            host.offer_change_back(Taken { session, directory, order });
        }
        Ok(_) => {}
    }
}
