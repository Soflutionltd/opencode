// Settings > Privacy, and the question of the first launch. The service of this computer keeps the
// choice and the reports, and sends them (`/api/experimental/statistics`): this half only asks it.

const plugin = require("@opencode/plugin");

const PATH = "local:/api/experimental/statistics";
// How long, in milliseconds, what was read earlier is good enough when the page is drawn.
const FRESH = 5000;
// Seconds before the question, and between two tries while something else shows.
const CALM = 4;

let _view = null;
function getView() {
    return _view || (_view = require("./view.js"));
}

module.exports = plugin.defineWindow((ctx) => {
    const Dialog = ctx.GetService("Dialog");
    const I18n = ctx.GetService("I18n");
    const Server = ctx.GetService("Server");
    const Store = ctx.GetService("Store");
    const System = ctx.GetService("System");
    const Toast = ctx.GetService("Toast");
    const asked = Store.Value("asked", false);
    const rev = ctx.CreateSignal();
    // `told` is the last answer of the service: `{on, sent, example}`.
    const state = { told: null, failed: false, read: 0, busy: false, example: false, day: 0 };
    let waiting = null;

    async function ask(method, body) {
        const answer = await Server.RequestAsync(method, PATH, body);
        return answer && answer.ok && answer.json ? answer.json : null;
    }

    async function load() {
        const told = await ask("GET");
        state.failed = told === null;
        state.read = System.Now();
        if (told !== null) {
            state.told = told;
        }
        rev.Fire();
    }

    async function choose(on) {
        if (state.told !== null) {
            state.told = { ...state.told, on };
        }
        rev.Fire();
        const said = await ask("PUT", { on });
        if (said === null) {
            Toast.Error(I18n.T("error"));
        } else {
            asked.Set(true);
        }
        await load();
    }

    async function erase() {
        state.busy = true;
        rev.Fire();
        const said = await ask("DELETE");
        state.busy = false;
        if (said === null) {
            Toast.Error(I18n.T("erase.error"));
        } else {
            Toast.Success(I18n.T("erase.done"));
        }
        await load();
    }

    const model = {
        I18n,
        state,
        choose: (on) => task.spawn(choose, on),
        load: () => task.spawn(load),
        erase: () => task.spawn(erase),
        read: () => {
            state.day = 0;
            Dialog.Open("sent");
        },
        turn: (by) => {
            state.day += by;
            rev.Fire();
        },
        example: () => {
            state.example = !state.example;
            rev.Fire();
        },
        answer: (on) => {
            Dialog.Close();
            task.spawn(choose, on);
        },
        close: () => Dialog.Close(),
    };

    // Asked until it has an answer, never over something else.
    async function question() {
        waiting = null;
        if (Dialog.AnyOpen()) {
            later();
            return;
        }
        await load();
        if (state.told === null) {
            later();
        } else if (state.told.on !== null) {
            asked.Set(true);
        } else {
            Dialog.Open("ask");
        }
    }

    function later() {
        waiting = task.delay(CALM, () => task.spawn(question));
    }

    if (asked.Get() !== true) {
        later();
    }

    ctx.AddSettingsPage({
        id: "privacy",
        icon: "shield",
        title: I18n.T("title"),
        description: I18n.T("description"),
        entries: [
            {
                id: "privacy-statistics",
                title: I18n.T("statistics.title"),
                description: I18n.T("statistics.description"),
                keywords: "telemetry analytics anonymous usage data",
            },
            { id: "privacy-sent", title: I18n.T("sent.title"), keywords: "telemetry report data" },
            { id: "privacy-erase", title: I18n.T("erase.title"), keywords: "telemetry delete data" },
        ],
        render: (v) => {
            if (System.Now() - state.read > FRESH) {
                state.read = System.Now();
                model.load();
            }
            return v.Memo("page", rev.Version(), () => getView().page(model));
        },
    });

    ctx.AddDialog({
        id: "ask",
        title: I18n.T("ask.title"),
        size: "normal",
        radius: 12,
        render: (v) => v.Memo("ask", rev.Version(), () => getView().question(model)),
        // Leaving without an answer is a no.
        onDismiss: () => task.spawn(choose, false),
    });

    ctx.AddDialog({
        id: "sent",
        title: I18n.T("sent.title"),
        size: "normal",
        radius: 12,
        render: (v) => v.Memo("sent", rev.Version(), () => getView().sent(model)),
    });

    ctx.Disposing.Connect(() => {
        if (waiting !== null) {
            task.cancel(waiting);
        }
    });
});
