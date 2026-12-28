// Settings > iPhone: the linked phones, the dialog whose QR code links one, and the display
// setting. The service of this computer owns the links (`/api/experimental/phone`); this half only
// asks it. While the dialog shows a code the list is read again, so the dialog closes by itself
// once a phone has used it.

const plugin = require("@opencode/plugin");

const PHONES = "local:/api/experimental/phone";
// Seconds between two reads of the list while a code is shown.
const EVERY = 2;
// How long, in milliseconds, a list read earlier is good enough when the page is drawn.
const FRESH = 5000;

let _view = null;
function getView() {
    return _view || (_view = require("./view.js"));
}

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Dialog = ctx.GetService("Dialog");
    const Layout = ctx.GetService("Layout");
    const Server = ctx.GetService("Server");
    const System = ctx.GetService("System");
    const Toast = ctx.GetService("Toast");
    const Qr = ctx.GetService("Qr");
    const Contracts = ctx.GetService("Contracts");
    const live = Contracts.Use("pairing");
    const rev = ctx.CreateSignal();

    // `phones` is null until the first answer, and `away` when there is no relay. `code` is null when none is shown, else
    // `{status: "loading" | "ready" | "failed", text, until, known}`.
    const state = { phones: null, away: null, failed: false, read: 0, code: null, removing: {}, screenFailed: false };
    let ticker = null;
    let turn = 0;

    async function ask(method, path, body) {
        const answer = await Server.RequestAsync(method, path, body);
        return answer && answer.ok && answer.json ? answer.json : null;
    }

    async function load() {
        turn += 1;
        const mine = turn;
        const said = await ask("GET", PHONES);
        if (mine !== turn) {
            return;
        }
        state.failed = said === null;
        state.read = System.Now();
        if (said !== null) {
            state.phones = said.data;
            state.away = said.away ?? null;
        }
        rev.Fire();
    }

    function stop() {
        if (ticker !== null) {
            task.cancel(ticker);
            ticker = null;
        }
        state.code = null;
    }

    function tick(left) {
        ticker = task.delay(1, () => {
            ticker = null;
            const code = state.code;
            if (code === null || !Dialog.IsOpen("pair")) {
                stop();
                rev.Fire();
                return;
            }
            if (code.status === "ready" && System.Now() >= code.until) {
                show();
                return;
            }
            rev.Fire();
            tick(left <= 1 ? EVERY : left - 1);
            if (left <= 1 && code.status === "ready") {
                task.spawn(watch);
            }
        });
    }

    async function watch() {
        const code = state.code;
        await load();
        if (code === null || state.code !== code || state.phones === null) {
            return;
        }
        const fresh = state.phones.find((phone) => !code.known.includes(phone.id));
        if (fresh) {
            stop();
            Dialog.Close();
            Toast.Success(I18n.T("linked", { name: fresh.name }));
            rev.Fire();
        }
    }

    function show() {
        stop();
        const code = { status: "loading", known: (state.phones || []).map((phone) => phone.id) };
        state.code = code;
        rev.Fire();
        task.spawn(async () => {
            const said = await ask("POST", `${PHONES}/code`);
            if (state.code !== code) {
                return;
            }
            if (said === null) {
                code.status = "failed";
            } else {
                code.status = "ready";
                code.text = said.text;
                code.until = System.Now() + said.expires_in * 1000;
            }
            rev.Fire();
        });
        tick(EVERY);
    }

    function remove(id) {
        state.removing[id] = true;
        rev.Fire();
        task.spawn(async () => {
            const said = await ask("DELETE", `${PHONES}/${id}`);
            delete state.removing[id];
            if (said === null) {
                Toast.Error(I18n.T("remove.error"));
            }
            await load();
        });
    }

    function setAway(on) {
        state.away = on;
        rev.Fire();
        task.spawn(async () => {
            const said = await ask("PUT", `${PHONES}/away`, { on });
            if (said === null) {
                Toast.Error(I18n.T("away.error"));
            }
            await load();
        });
    }

    const page = {
        I18n,
        System,
        Qr,
        state,
        load: () => task.spawn(load),
        open: () => {
            show();
            Dialog.Open("pair");
        },
        close: () => {
            stop();
            Dialog.Close();
        },
        show,
        remove,
        setAway,
        screen: () => (live.State() === "active" ? live.Get().screenActive === true : null),
        setScreen: (enabled) => {
            state.screenFailed = !live.Get().setScreen(enabled);
            rev.Fire();
        },
    };

    live.Changed.Connect(() => rev.Fire());

    function version() {
        return `${live.Generation()}|${rev.Version()}`;
    }

    ctx.AddSettingsPage({
        id: "pairing",
        icon: "pair",
        title: I18n.T("title"),
        description: I18n.T("description"),
        entries: [
            { id: "pairing", title: I18n.T("pair.title"), keywords: "pair device qr phone iphone mobile link" },
            {
                id: "settings-phone-away",
                title: I18n.T("away.title"),
                description: I18n.T("away.description"),
                keywords: "internet relay remote access cellular",
            },
            {
                id: "settings-keep-screen-active",
                title: I18n.T("screenActive.title"),
                description: I18n.T("screenActive.description"),
                keywords: "display sleep awake local",
            },
        ],
        render: (v) => {
            if (System.Now() - state.read > FRESH) {
                state.read = System.Now();
                page.load();
            }
            return v.Memo("page", version(), () => getView().page(page));
        },
    });

    ctx.AddDialog({
        id: "pair",
        title: I18n.T("pair.title"),
        size: "normal",
        render: (v) => v.Memo("dialog", version(), () => getView().dialog(page)),
        onDismiss: () => {
            stop();
            rev.Fire();
        },
    });

    ctx.AddCommand({
        id: "open",
        title: I18n.T("pair.title"),
        group: I18n.T("command.category.server"),
        slash: { name: "pair" },
        run: () => Layout.OpenSettings("pairing"),
    });

    ctx.Disposing.Connect(stop);
});
