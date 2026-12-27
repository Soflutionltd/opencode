// The next message, offered in gray in the empty composer once a reply ends: Tab takes it, typing
// makes it go. Off until the user turns it on in Settings, as each one asks a small model.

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
    let focused = true;

    function here() {
        const session = Sessions.Routed();
        return session == null ? null : session.id;
    }

    function current() {
        const sid = here();
        return on.Get() && sid != null ? offers[sid] : undefined;
    }

    function show() {
        const text = current();
        if (text && Composer.IsEmpty()) {
            Composer.SetGhostText(`${text}  ⇥`);
        } else {
            Composer.ClearGhostText();
        }
    }

    Server.OnEvent("session.execution.").Connect(async (event) => {
        const sid = event.data && event.data.sessionID;
        if (!sid) {
            return;
        }
        delete offers[sid];
        if (sid !== here()) {
            return;
        }
        show();
        if (event.type !== "session.execution.succeeded" || !on.Get() || !focused || !Composer.IsEmpty()) {
            return;
        }
        const ticket = {};
        offers[sid] = undefined;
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
    });
    const asked = Object.create(null);

    Composer.Submitted.Connect(() => {
        const sid = here();
        if (sid != null) {
            delete offers[sid];
            delete asked[sid];
        }
    });
    Composer.TextChanged.Connect((text) => {
        if (text === "" && current()) {
            show();
        }
    });
    Sessions.RoutedChanged.Connect(show);
    on.Changed.Connect(show);
    ctx.FocusChanged.Connect((now) => {
        focused = now;
    });

    ctx.AddCommand({
        id: "take",
        title: I18n.T("take"),
        section: "session",
        bind: "tab",
        editable: true,
        hidden: true,
        requiresSession: true,
        run: () => {
            const text = current();
            if (!text || !Composer.Focused() || Composer.Composing() || !Composer.IsEmpty()) {
                return false;
            }
            Composer.SetText(text);
            Composer.Focus();
            return true;
        },
    });

    ctx.AddSettingsPage({
        id: "suggestion",
        page: "general",
        title: I18n.T("section"),
        entries: [{ id: "suggestion-on", title: I18n.T("title"), description: I18n.T("about"), keywords: "suggestion tab next message ghost" }],
        render: () =>
            ui.settingsList({ title: I18n.T("section") }, [
                ui.settingsRow(
                    { id: "suggestion-on", title: I18n.T("title"), description: I18n.T("about") },
                    ui.switch({ checked: on.Get(), label: I18n.T("title"), onChange: (event) => on.Set(event.checked) })
                ),
            ]),
    });
});
