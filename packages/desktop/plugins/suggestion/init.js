// Local suggestions respect an explicit opt-out. Accepting one only fills the composer.

const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Sessions = ctx.GetService("Sessions");
    const Server = ctx.GetService("Server");
    const Composer = ctx.GetService("Composer");
    const on = ctx.GetService("Store").Value("on", true);
    const states = Object.create(null);
    let focused = true;

    function here() {
        const session = Sessions.Routed();
        return session == null ? null : `${session.serverId}\n${session.id}`;
    }

    function current() {
        const sid = here();
        const state = sid == null ? null : states[sid];
        return on.Get() && state && state.phase === "offered" && !Sessions.Routed().busy ? state.text : null;
    }

    function transition(sid, next) {
        if (next == null) {
            delete states[sid];
        } else {
            if (!states[sid]) {
                const ids = Object.keys(states);
                if (ids.length >= 64) {
                    const oldest = ids[0] === here() ? ids[1] : ids[0];
                    delete states[oldest];
                }
            }
            states[sid] = next;
        }
        if (sid === here()) refresh();
    }

    function refresh() {
        const sid = here();
        const text = current();
        if (text && Composer.IsEmpty()) {
            Composer.SetGhostText(text);
        } else {
            Composer.ClearGhostText();
        }
        const state = sid == null ? null : states[sid];
        if (state && state.phase === "waiting" && focused && on.Get() && Composer.IsEmpty()) {
            ask(sid, Sessions.Routed(), state.attempt);
        }
    }

    async function ask(sid, target, attempt) {
        const ticket = { phase: "loading" };
        states[sid] = ticket;
        let res;
        try {
            // Older services only implement POST, which can spend tokens. Never fall back to it.
            const locale = Server.EncodeUri(I18n.Locale().id);
            res = await Server.RequestAsync("GET", `/api/experimental/session/${Server.EncodeUri(target.id)}/suggestion?locale=${locale}`, null, { server: target.serverId });
        } catch {
            res = null;
        }
        if (states[sid] !== ticket) return;
        const session = Sessions.Get(target.id, target.serverId);
        if (!session) return transition(sid, null);
        if (!res || !res.ok || !res.json || res.json.retry || (session && session.busy)) {
            if (attempt >= 2) return transition(sid, null);
            const retry = { phase: "retry" };
            states[sid] = retry;
            setTimeout(() => {
                if (states[sid] === retry) transition(sid, { phase: "waiting", attempt: attempt + 1 });
            }, 350 * (attempt + 1));
            return;
        }
        const text = res.json.data;
        transition(sid, text ? { phase: "offered", text } : null);
    }

    Server.OnEvent("session.execution.").Connect((event) => {
        if (!event.data || !event.data.sessionID) return;
        const sid = `${event.serverId}\n${event.data.sessionID}`;
        const ready = on.Get() && event.type === "session.execution.succeeded";
        transition(sid, ready ? { phase: "waiting", attempt: 0 } : null);
    });

    function dismiss() {
        const sid = here();
        if (sid != null && states[sid] && states[sid].phase !== "dismissed") {
            transition(sid, { phase: "dismissed", version: Sessions.Routed().messagesVersion });
        }
    }
    Composer.Submitted.Connect(dismiss);
    Composer.TextChanged.Connect((text) => {
        if (text !== "") dismiss();
        else if (states[here()]) refresh();
    });
    function restore() {
        const sid = here();
        const state = states[sid];
        // A reply may have changed while the window was away or disconnected.
        if (!sid || !on.Get() || !Composer.IsEmpty() || Sessions.Routed().busy || (state && state.phase === "dismissed" && state.version === Sessions.Routed().messagesVersion)) {
            return refresh();
        }
        transition(sid, { phase: "waiting", attempt: 0 });
    }
    Sessions.RoutedChanged.Connect(restore);
    I18n.Changed.Connect(() => {
        for (const sid of Object.keys(states)) {
            if (states[sid].phase !== "dismissed") delete states[sid];
        }
        restore();
    });
    Server.Connected.Connect((connected) => {
        if (connected) restore();
    });
    on.Changed.Connect(() => {
        if (!on.Get()) {
            for (const sid of Object.keys(states)) delete states[sid];
        }
        restore();
    });
    ctx.FocusChanged.Connect((now) => {
        focused = now;
        if (now && !states[here()]) restore();
        else if (now) refresh();
    });
    restore();

    // Anywhere else, or once something is written, the key keeps its usual work.
    function take() {
        const text = current();
        if (!text || !Composer.Focused() || Composer.Composing() || !Composer.IsEmpty()) {
            return false;
        }
        dismiss();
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
