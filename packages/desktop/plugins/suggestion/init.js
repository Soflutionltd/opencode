// The next message, offered in gray in the empty composer once a reply ends, or when the user comes
// back to one that ended meanwhile: the right arrow or Tab takes it, typing makes it go. Off until the user turns it on
// in Settings, as each one asks a small model.

const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Sessions = ctx.GetService("Sessions");
    const Server = ctx.GetService("Server");
    const Composer = ctx.GetService("Composer");
    const on = ctx.GetService("Store").Value("on", false);
    // What is offered in each conversation, until something is sent there.
    const offers = Object.create(null);
    const asked = Object.create(null);
    // The conversations whose reply ended while the user was elsewhere.
    const waiting = Object.create(null);
    let focused = true;

    function here() {
        const session = Sessions.Routed();
        return session == null ? null : session.id;
    }

    function current() {
        const sid = here();
        return on.Get() && sid != null ? offers[sid] : undefined;
    }

    function forget(sid) {
        delete offers[sid];
        delete asked[sid];
        delete waiting[sid];
    }

    function show() {
        const text = current();
        if (text && Composer.IsEmpty()) {
            Composer.SetGhostText(`${text}  →`);
        } else {
            Composer.ClearGhostText();
        }
    }

    // Asks for the conversation on screen, once its reply is in front of the user.
    async function ask() {
        const sid = here();
        if (sid == null || !waiting[sid] || !on.Get() || !focused || !Composer.IsEmpty()) {
            return;
        }
        delete waiting[sid];
        const ticket = {};
        asked[sid] = ticket;
        const res = await Server.RequestAsync("POST", `/api/experimental/session/${Server.EncodeUri(sid)}/suggestion`, {});
        const session = Sessions.Get(sid);
        // Another reply began meanwhile. A suggestion that failed is not worth a message.
        if (asked[sid] !== ticket || !res.ok || !res.json || !res.json.data || (session && session.busy)) {
            return;
        }
        offers[sid] = res.json.data;
        if (sid === here()) {
            show();
        }
    }

    Server.OnEvent("session.execution.").Connect((event) => {
        const sid = event.data && event.data.sessionID;
        if (!sid) {
            return;
        }
        forget(sid);
        if (event.type === "session.execution.succeeded") {
            waiting[sid] = true;
        }
        if (sid === here()) {
            show();
            ask();
        }
    });

    Composer.Submitted.Connect(() => {
        const sid = here();
        if (sid != null) {
            forget(sid);
        }
    });
    Composer.TextChanged.Connect((text) => {
        if (text === "" && current()) {
            show();
        }
    });
    Sessions.RoutedChanged.Connect(() => {
        show();
        ask();
    });
    on.Changed.Connect(() => {
        show();
        ask();
    });
    ctx.FocusChanged.Connect((now) => {
        focused = now;
        ask();
    });

    // Anywhere else, or once something is written, the key keeps its usual work.
    function take() {
        const text = current();
        if (!text || !Composer.Focused() || Composer.Composing() || !Composer.IsEmpty()) {
            return false;
        }
        Composer.SetText(text);
        Composer.Focus();
        return true;
    }

    for (const [id, bind] of [
        ["take", "right"],
        ["take-tab", "tab"],
    ]) {
        ctx.AddCommand({ id, title: I18n.T("take"), section: "session", bind, editable: true, hidden: true, requiresSession: true, run: take });
    }

    ctx.AddSettingsPage({
        id: "suggestion",
        page: "general",
        title: I18n.T("section"),
        entries: [{ id: "suggestion-on", title: I18n.T("title"), description: I18n.T("about"), keywords: "suggestion tab right arrow next message ghost" }],
        render: () =>
            ui.settingsList({ title: I18n.T("section") }, [
                ui.settingsRow(
                    { id: "suggestion-on", title: I18n.T("title"), description: I18n.T("about") },
                    ui.switch({ checked: on.Get(), label: I18n.T("title"), onChange: (event) => on.Set(event.checked) })
                ),
            ]),
    });
});
