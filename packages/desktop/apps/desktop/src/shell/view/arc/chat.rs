//! The menu that switches between Arc and ArcCode.
use super::*;
use opencode_kernel::KernelBuilder;

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    spaces::register(b);
}

pub(super) fn switcher(p: &Pal, arc: bool) -> El {
    let name = if arc { "Arc" } else { BRAND };
    let anchor = if arc {
        "arc-chat-switch"
    } else {
        "arc-code-switch"
    };
    button(p, anchor, name)
        .gap(7.0)
        .px(3.0)
        .h(32.0)
        .child(mark(p))
        .child(
            text(name)
                .font(TextStyle::new(17.0, BRAND_WEIGHT).lh(22.0))
                .color(p.text),
        )
        .child(icon(&ic::CHEVRON_DOWN, 12.0).color(p.faint))
        .menu_button(anchor, move |s: &mut App, tx: &mut Tx| {
            let menu = Menu::new(name)
                .min_width(290.0)
                .item(
                    Item::new("chat", "Arc")
                        .hint(tr("Chat, write, search", "Discuter, écrire, chercher"))
                        .radio(arc)
                        .enabled(projects::local(s)),
                )
                .item(
                    Item::new("code", BRAND)
                        .hint(tr("Work on your projects", "Travailler sur vos projets"))
                        .radio(!arc),
                );
            popup::open_drawn(
                s,
                menu,
                anchor.to_owned(),
                tx,
                move |s, choice, tx| match choice {
                    Some("chat") if !arc => spaces::enter(s, tx),
                    Some("code") if arc => spaces::leave(s, tx),
                    _ => {}
                },
            )
        })
}
