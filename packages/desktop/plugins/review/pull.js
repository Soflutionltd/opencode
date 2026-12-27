// The pull request of the current branch: how its checks go, what its reviewers ask, and buttons
// that have the conversation deal with either. The service reads it with the user's own `gh`;
// without one, or without a pull request, nothing shows.

const ui = require("@opencode/ui");

const pull = {};

// Seconds between two reads while it shows: shorter while a check runs.
const BUSY = 30;
const CALM = 180;

function again(env, seconds) {
    if (env.pullTimer != null) {
        return;
    }
    env.pullTimer = task.delay(seconds, () => {
        env.pullTimer = null;
        env.pulled.Fire();
    });
}

async function fix(env, sid, what) {
    const res = await env.Server.RequestAsync("POST", `/api/experimental/session/${env.Server.EncodeUri(sid)}/pull/fix`, { what });
    if (!res.ok) {
        const told = res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
        env.Toast.Error(env.I18n.T("pull.failed"), told);
    }
    env.pulled.Fire();
}

function words(text, color, more) {
    return ui.text(text, { size: 13, weight: "regular", lineHeight: 16, tracking: -0.04, color, noWrap: true, shrink: false, ...more });
}

function dot(color) {
    return ui.row({ w: 8, h: 8, radius: 4, shrink: false, fill: color }, []);
}

pull.bar = function (env, sid, width) {
    const session = env.Sessions.Get(sid);
    if (session == null || !session.directory) {
        return null;
    }
    const path = `/api/experimental/vcs/pull?location%5Bdirectory%5D=${env.Server.EncodeUri(session.directory)}`;
    const read = env.Server.Resource(path, env.pulled.Version());
    const own = read.json != null && typeof read.json === "object" ? read.json.data : null;
    if (own == null) {
        if (read.json != null) {
            again(env, CALM);
        }
        return null;
    }
    const T = env.I18n.T;
    const live = own.state === "open" || own.state === "draft";
    const by = { failed: [], running: [], passed: [], skipped: [] };
    for (const check of own.checks) {
        by[check.state].push(check);
    }
    if (live) {
        again(env, by.running.length > 0 ? BUSY : CALM);
    }
    const facts = [];
    if (own.state !== "open") {
        facts.push(words(T(`pull.${own.state}`), "text-muted"));
    }
    if (live && own.conflict) {
        facts.push(words(T("pull.conflict"), "status-danger"));
    }
    if (live && by.failed.length > 0) {
        facts.push(words(T("pull.checksFailed", { count: by.failed.length }), "status-danger"));
    }
    if (live && by.running.length > 0) {
        facts.push(words(T("pull.checksRunning", { count: by.running.length }), "status-warning"));
    }
    if (live && by.failed.length + by.running.length === 0 && by.passed.length > 0) {
        facts.push(words(T("pull.checksPassed"), "status-success"));
    }
    if (live && own.review === "approved") {
        facts.push(words(T("pull.approved"), "status-success"));
    } else if (live && own.review === "changes") {
        facts.push(words(T("pull.changes"), "status-warning"));
    }
    const actions = [];
    function action(what, text) {
        actions.push(
            ui.button({ key: `pull-${what}`, text, size: "small", variant: "neutral", shrink: false, onPress: () => fix(env, sid, what) })
        );
    }
    if (live && own.conflict) {
        action("conflict", T("pull.fixConflict"));
    }
    if (live && by.failed.length > 0) {
        action("checks", T("pull.fixChecks"));
    }
    if (live && own.remarks.length > 0) {
        action("remarks", T("pull.fixRemarks", { count: own.remarks.length }));
    }
    const title = ui.row(
        {
            key: "pull-title",
            role: "button",
            label: T("pull.open", { number: own.number }),
            help: T("pull.open", { number: own.number }),
            h: 24,
            px: 4,
            gap: 6,
            align: "center",
            radius: 4,
            hover: "surface-hover",
            hoverTransition: "instant",
            shrink: true,
            minW: 0,
            onPress: () => env.System.OpenExternal(own.url),
        },
        [words(`#${own.number}`, "text-muted"), words(own.title, "text-base", { weight: "medium", shrink: true, minW: 0, fadeOut: true })]
    );
    const rows = [
        ui.row({ key: "pull-head", w: "full", minH: 40, pl: 12, pr: 8, gap: 12, align: "center", shrink: false }, [
            title,
            ui.spacer(),
            ...(width === 0 || width >= 560 ? facts : []),
        ]),
    ];
    if (width > 0 && width < 560 && facts.length > 0) {
        rows.push(ui.row({ key: "pull-facts", w: "full", px: 16, pb: 8, gap: 12, wrap: true, shrink: false }, facts));
    }
    if (live && by.failed.length > 0) {
        rows.push(
            ui.col(
                { key: "pull-list", w: "full", px: 8, pb: 4, maxH: 88, scrollY: true, shrink: false },
                by.failed.map((check, at) =>
                    ui.row(
                        {
                            key: `pull-check-${at}`,
                            role: "button",
                            label: check.name,
                            w: "full",
                            h: 28,
                            px: 8,
                            gap: 8,
                            align: "center",
                            shrink: false,
                            radius: 4,
                            hover: "surface-hover",
                            hoverTransition: "instant",
                            disabled: !check.url,
                            onPress: () => env.System.OpenExternal(check.url),
                        },
                        [dot("status-danger"), words(check.name, "text-base", { shrink: true, minW: 0, fadeOut: true })]
                    )
                )
            )
        );
    }
    if (actions.length > 0) {
        rows.push(ui.row({ key: "pull-actions", w: "full", px: 12, pb: 8, gap: 6, wrap: true, shrink: false }, actions));
    }
    rows.push(ui.divider({ color: "border-base" }));
    return ui.col({ key: "pull", w: "full", shrink: false, fill: "bg-base" }, rows);
};

module.exports = pull;
