// The page and its dialogs, loaded once one of them opens.

const ui = require("@opencode/ui");

const BODY = Object.freeze({ size: 13, weight: "regular", lineHeight: 20, tracking: -0.04, color: "text-muted", wrap: true });
const HEAD = Object.freeze({ size: 13, weight: "medium", lineHeight: 20, tracking: -0.04, color: "text-chrome" });
const LEAVES = ["versions", "models", "durations", "failures", "extensions"];
const STAYS = ["messages", "code", "keys", "names", "servers"];

function heading(title, text) {
    return ui.col({ w: "full", gap: 4 }, [
        ui.text(title, { size: 15, weight: "medium", lineHeight: 20, tracking: -0.13, color: "text-chrome", wrap: true }),
        ui.text(text, BODY),
    ]);
}

// A report as it leaves: not a word is added or hidden.
function words(report) {
    return ui.col({ key: "privacy-report", w: "full", h: 300, scrollY: true }, [
        ui.code({ content: JSON.stringify(report, null, 2), language: "json", wrap: true, w: "full" }),
    ]);
}

function page({ I18n, state, ...model }) {
    const told = state.told;
    if (told === null) {
        return state.failed
            ? ui.row({ gap: 8, align: "center", wrap: true }, [
                  ui.text(I18n.T("unreachable"), { ...BODY, color: "status-danger", role: "alert" }),
                  ui.button({ text: I18n.T("retry"), variant: "ghost", size: "small", onPress: model.load }),
              ])
            : ui.loader({ size: 16 });
    }
    const count = told.sent.length;
    return ui.settingsList({ key: "privacy-list" }, [
        ui.settingsRow(
            { id: "privacy-statistics", title: I18n.T("statistics.title"), description: I18n.T("statistics.description") },
            ui.switch({
                key: "privacy-switch",
                label: I18n.T("statistics.title"),
                checked: told.on === true,
                onChange: (event) => model.choose(event.checked === true),
            })
        ),
        ui.settingsRow(
            {
                id: "privacy-sent",
                title: I18n.T("sent.title"),
                description: count === 0 ? I18n.T("sent.none") : I18n.T("sent.days", { count }),
            },
            ui.button({
                key: "privacy-read",
                text: I18n.T(count === 0 ? "example" : "read"),
                variant: "neutral",
                onPress: model.read,
            })
        ),
        ui.settingsRow(
            { id: "privacy-erase", title: I18n.T("erase.title"), description: I18n.T("erase.description") },
            ui.button({
                key: "privacy-erase-button",
                text: I18n.T("erase"),
                variant: "neutral",
                disabled: count === 0,
                loading: state.busy,
                onPress: model.erase,
            })
        ),
    ]);
}

function question({ I18n, state, ...model }) {
    const list = (title, kind, names) =>
        ui.col({ w: "50%", grow: 1, shrink: true, minW: 0, gap: 4 }, [
            ui.text(I18n.T(title), HEAD),
            ...names.map((name) => ui.text(I18n.T(`${kind}.${name}`), BODY)),
        ]);
    return ui.col({ key: "privacy-ask", w: "full", gap: 16, pad: 20 }, [
        heading(I18n.T("ask.title"), I18n.T("ask.text")),
        state.example && state.told !== null
            ? words(state.told.example)
            : ui.row({ w: "full", gap: 20, align: "start" }, [
                  list("leaves", "leaves", LEAVES),
                  list("stays", "stays", STAYS),
              ]),
        ui.row({ w: "full", gap: 8, align: "center" }, [
            ui.button({
                key: "privacy-example",
                text: I18n.T(state.example ? "back" : "example"),
                variant: "ghost",
                ml: -12,
                onPress: model.example,
            }),
            ui.spacer(),
            // The same weight for both answers.
            ui.button({ key: "privacy-no", text: I18n.T("no"), variant: "neutral", onPress: () => model.answer(false) }),
            ui.button({ key: "privacy-yes", text: I18n.T("yes"), variant: "neutral", onPress: () => model.answer(true) }),
        ]),
    ]);
}

function sent({ I18n, state, ...model }) {
    const rows = state.told === null ? [] : state.told.sent;
    const at = Math.min(state.day, Math.max(0, rows.length - 1));
    const row = rows[at];
    const example = state.told === null ? {} : state.told.example;
    return ui.col({ key: "privacy-sent", w: "full", gap: 16, pad: 20 }, [
        heading(I18n.T("sent.title"), row ? I18n.T("sent.about", { day: row.day }) : I18n.T("sent.example")),
        words(row ? row.report : example),
        ui.row({ w: "full", gap: 8, align: "center" }, [
            ...(rows.length > 1
                ? [
                      ui.button({ text: I18n.T("older"), variant: "ghost", disabled: at >= rows.length - 1, onPress: () => model.turn(1) }),
                      ui.button({ text: I18n.T("newer"), variant: "ghost", disabled: at === 0, onPress: () => model.turn(-1) }),
                  ]
                : []),
            ui.spacer(),
            ui.button({ key: "privacy-close", text: I18n.T("close"), variant: "neutral", autofocus: true, onPress: model.close }),
        ]),
    ]);
}

module.exports = { page, question, sent };
