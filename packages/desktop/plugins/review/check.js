// The code review by the assistant: a bar under the review's toolbar that starts it, follows it
// and lists what it found. The app draws each remark under its line in the diff as well.

const ui = require("@opencode/ui");

const check = {};

const COLORS = { bug: "status-danger", risk: "status-warning", suggestion: "text-interactive" };

function route(env, sid) {
    return `/api/experimental/session/${env.Server.EncodeUri(sid)}/review`;
}

async function send(env, sid, method, path, body) {
    const res = await env.Server.RequestAsync(method, route(env, sid) + path, body);
    if (!res.ok) {
        const told = res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
        env.Toast.Error(env.I18n.T("check.failed"), told);
    }
    env.checked.Fire();
}

function words(text, color, more) {
    return ui.text(text, { size: 13, weight: "regular", lineHeight: 16, tracking: -0.04, color, noWrap: true, fadeOut: true, shrink: true, minW: 0, ...more });
}

function finding(env, sid, own, focus) {
    const name = own.file.slice(own.file.lastIndexOf("/") + 1);
    return ui.row(
        {
            key: `check-row-${own.id}`,
            role: "button",
            label: `${env.I18n.T(`check.${own.kind}`)}, ${own.file}:${own.line}. ${own.text}`,
            help: own.text,
            w: "full",
            h: 28,
            px: 8,
            gap: 8,
            align: "center",
            shrink: false,
            radius: 4,
            hover: "surface-hover",
            press: "surface-press",
            hoverTransition: "instant",
            onPress: () => focus(own.file),
        },
        [
            ui.row({ w: 8, h: 8, radius: 4, shrink: false, fill: COLORS[own.kind] || COLORS.suggestion }, []),
            words(`${name}:${own.line}`, "text-base", { weight: "medium", shrink: false }),
            words(own.text.replace(/\s+/g, " "), "text-muted", { grow: 1 }),
        ]
    );
}

// Nothing for a comparison the service does not review, or a service without reviews.
check.bar = function (env, sid, doc, width, focus) {
    if (doc.Source() !== "git") {
        return null;
    }
    const read = env.Server.Resource(route(env, sid), `${env.checked.Version()}:${doc.Version()}`);
    if (read.json == null || typeof read.json !== "object" || read.json.data === undefined) {
        return null;
    }
    const review = read.json.data;
    const T = env.I18n.T;
    function button(id, text, variant, method, path, body) {
        return ui.button({
            key: `check-${id}`,
            text,
            size: "small",
            variant,
            shrink: false,
            onPress: () => send(env, sid, method, path, body),
        });
    }
    let told;
    const actions = [];
    const found = review != null ? review.remarks : [];
    if (review == null) {
        told = T("check.offer");
        actions.push(button("start", T("check.start"), "neutral", "POST", "", {}));
    } else if (review.running) {
        told = found.length > 0 ? T("check.runningFound", { count: found.length }) : T("check.running");
        actions.push(button("stop", T("check.stop"), "neutral", "DELETE", "", null));
    } else {
        if (review.outcome !== "succeeded") {
            told = T("check.unfinished");
        } else {
            told = found.length > 0 ? T("check.found", { count: found.length }) : T("check.clean");
        }
        actions.push(button("close", T("check.close"), "ghost-muted", "DELETE", "", null));
        actions.push(button("start", T("check.again"), "ghost-muted", "POST", "", {}));
        if (found.length > 0) {
            actions.push(button("fix", T("check.fixAll"), "neutral", "POST", "/fix", {}));
        }
    }
    // The words go over the buttons where both don't fit on one line.
    const narrow = width > 0 && width < 460;
    const buttons = ui.row({ gap: 4, align: "center", shrink: false }, actions);
    const rows = [
        narrow
            ? ui.col({ key: "check-head", w: "full", px: 12, py: 8, gap: 8, shrink: false }, [
                  words(told, "text-muted", { noWrap: false, fadeOut: false, wrap: true }),
                  buttons,
              ])
            : ui.row({ key: "check-head", w: "full", h: 40, pl: 16, pr: 8, gap: 8, align: "center", shrink: false }, [
                  words(told, "text-muted", { grow: 1 }),
                  buttons,
              ]),
    ];
    if (found.length > 0) {
        rows.push(
            ui.col(
                { key: "check-list", role: "list", label: told, w: "full", maxH: 148, scrollY: true, shrink: false, px: 8, pb: 8 },
                found.map((own) => finding(env, sid, own, focus))
            )
        );
    }
    rows.push(ui.divider({ color: "border-base" }));
    return ui.col({ key: "check", w: "full", shrink: false, fill: "bg-base" }, rows);
};

module.exports = check;
