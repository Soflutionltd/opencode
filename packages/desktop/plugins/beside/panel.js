// A conversation's tab: its last messages, what it waits for and a field to answer it.

const ui = require("@opencode/ui");

const panel = {};

const SHOWN = 40;
const LINE = Object.freeze({ size: 13, weight: "regular", lineHeight: 18, color: "text-muted" });
const CUT = Object.freeze({ noWrap: true, truncate: true, shrink: true, minW: 0 });

function base(env, sid) {
    return `/api/session/${env.Server.EncodeUri(sid)}`;
}

async function send(env, sid, path, body) {
    const res = await env.Server.RequestAsync("POST", base(env, sid) + path, body);
    if (!res.ok) {
        const told = res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
        env.Toast.Error(env.I18n.T("failed"), told);
    }
    return res.ok;
}

panel.submit = async function (env, sid) {
    const editor = env.editor(sid);
    const text = editor.Text().trim();
    if (text === "") {
        return;
    }
    editor.SetText("");
    // Kept when it could not be sent, unless something else was typed since.
    if (!(await send(env, sid, "/prompt", { text })) && editor.Text() === "") {
        editor.SetText(text);
    }
};

function user(message) {
    const told = message.metadata && message.metadata.displayText;
    const text = (typeof told === "string" && told) || message.text || "";
    return ui.row({ key: message.id, w: "full", justify: "end", pt: 12 }, [
        ui.col({ maxW: 520, w: "85%", align: "end" }, [
            ui.col({ px: 12, py: 8, radius: 10, fill: "surface-2", shrink: true }, [
                ui.text(text, { size: 14, lineHeight: 21, color: "text-chrome", wrap: true, selectable: true, dir: "auto" }),
            ]),
        ]),
    ]);
}

// One line for a tool: what it is and what it was asked.
function tool(env, part) {
    const input = (part.state && part.state.input) || {};
    const about = [input.description, input.command, input.filePath, input.path, input.pattern, input.query, input.url].find(
        (one) => typeof one === "string" && one !== ""
    );
    const status = part.state ? part.state.status : "";
    const failed = status === "error";
    const row = [ui.text(part.name, LINE, { weight: "medium", color: failed ? "status-danger" : "text-base", noWrap: true, shrink: false })];
    if (about) {
        row.push(ui.text(about.replace(/\s+/g, " "), LINE, CUT));
    }
    if (failed) {
        row.push(ui.text(env.I18n.T("toolFailed"), LINE, { noWrap: true, shrink: false }));
    }
    return ui.row({ key: part.id, w: "full", gap: 8, align: "center", h: 24 }, row);
}

function assistant(env, message) {
    const parts = [];
    (message.content || []).forEach((part, index) => {
        if (part.type === "text" && part.text) {
            parts.push(ui.markdown({ key: `text-${index}`, source: part.text, w: "full", streaming: !message.time.completed }));
        } else if (part.type === "tool") {
            parts.push(tool(env, part));
        }
    });
    if (message.error) {
        const stopped = message.error.type === "aborted";
        const told = stopped ? env.I18n.T("stopped") : message.error.message || env.I18n.T("failed");
        parts.push(ui.text(told, LINE, { color: stopped ? "text-muted" : "status-danger", wrap: true, selectable: true }));
    }
    return parts.length === 0 ? null : ui.col({ key: message.id, w: "full", gap: 6, pt: 12 }, parts);
}

function request(env, sid, own) {
    const T = env.I18n.T;
    const meta = own.metadata || {};
    const asked = typeof meta.command === "string" ? meta.command : (own.resources || []).join("\n");
    const answer = (decision) => () => send(env, sid, `/permission/${env.Server.EncodeUri(own.id)}/reply`, { decision });
    return ui.col({ key: own.id, w: "full", gap: 8, px: 12, py: 10, radius: 8, border: "border-base" }, [
        ui.text(T("asks", { action: own.action }), LINE, { color: "text-base", weight: "medium" }),
        ui.col({ key: `asked-${own.id}`, w: "full", maxH: 120, scrollY: true }, [
            ui.text(asked, { size: 12, lineHeight: 18, color: "text-base", mono: true, wrap: true, selectable: true }),
        ]),
        ui.row({ gap: 8 }, [
            ui.button({ key: `allow-${own.id}`, text: T("allow"), size: "small", variant: "contrast", onPress: answer("once") }),
            ui.button({ key: `deny-${own.id}`, text: T("deny"), size: "small", variant: "neutral", onPress: answer("reject") }),
        ]),
    ]);
}

panel.render = function (env, view, props) {
    const sid = props.instance;
    if (!sid) {
        return null;
    }
    if (env.versions[sid] === undefined) {
        env.versions[sid] = 0;
    }
    env.changed.Version();
    const T = env.I18n.T;
    const version = env.versions[sid];
    const session = env.Sessions.Get(sid);
    const status = (session && session.status) || "idle";
    const busy = session != null && session.busy;
    const read = env.Server.Resource(`${base(env, sid)}/message?limit=${SHOWN}&order=desc`, version);
    const messages = read.json && Array.isArray(read.json.data) ? [...read.json.data].reverse() : [];
    const here = env.Sessions.Routed();
    const body = [];
    if (read.status === "error" && messages.length === 0) {
        body.push(ui.text(T("missing"), LINE, { wrap: true }));
    }
    for (const message of messages) {
        const live = message.type === "assistant" && !(message.time && message.time.completed);
        const node = view.Memo(`beside-${sid}-${message.id}`, `${live ? read.generation : "done"}:${env.I18n.Locale().id}`, () =>
            message.type === "user" ? user(message) : message.type === "assistant" ? assistant(env, message) : null
        );
        if (node) {
            body.push(node);
        }
    }
    // Sent, but not read by the agent yet.
    const sent = busy ? env.Server.Resource(`${base(env, sid)}/inbox`, version) : null;
    for (const own of (sent && sent.json && sent.json.data) || []) {
        if (own.type === "user" && own.payload) {
            body.push(ui.col({ key: `sent-${own.id}`, w: "full", opacity: 0.6 }, [user({ ...own.payload, id: own.id })]));
        }
    }
    const foot = [];
    if (status === "waiting-permission") {
        const asked = env.Server.Resource(`${base(env, sid)}/permission`, version);
        for (const own of (asked.json && asked.json.data) || []) {
            foot.push(request(env, sid, own));
        }
    }
    const go = () => env.Tabs.Open({ server: here ? here.serverId : undefined, sessionId: sid });
    if (status === "waiting-question") {
        foot.push(
            ui.row({ key: "question", w: "full", gap: 8, align: "center" }, [
                ui.text(T("question"), LINE, { grow: 1, wrap: true, shrink: true, minW: 0 }),
                ui.button({ key: "answer", text: T("answer"), size: "small", variant: "neutral", shrink: false, onPress: go }),
            ])
        );
    }
    const line = [
        busy ? ui.shimmer(T("working"), { size: 13, weight: "medium", lineHeight: 16 }) : ui.spacer(),
        ui.spacer(),
    ];
    if (busy) {
        line.push(
            ui.button({ key: "stop", text: T("stop"), size: "small", variant: "ghost-muted", onPress: () => send(env, sid, "/interrupt", {}) })
        );
    }
    line.push(ui.button({ key: "full", text: T("full"), size: "small", variant: "ghost-muted", onPress: go }));
    foot.push(ui.row({ key: "line", w: "full", h: 28, gap: 4, align: "center" }, line));
    foot.push(
        ui.row({ key: "say", w: "full", gap: 8, align: "end" }, [
            ui.field({
                key: "field",
                grow: 1,
                minW: 0,
                editor: env.editor(sid),
                label: T("placeholder"),
                placeholder: T("placeholder"),
                multiline: true,
                keys: ["Enter"],
                onSubmit: () => panel.submit(env, sid),
            }),
            ui.button({ key: "send", text: T("send"), size: "normal", variant: "contrast", shrink: false, onPress: () => panel.submit(env, sid) }),
        ])
    );
    return ui.col({ key: "beside", w: "full", h: "full", fill: "bg-base" }, [
        ui.col({ key: `scroll-${sid}`, w: "full", grow: 1, minH: 0, scrollY: true, stickBottom: true, align: "center" }, [
            ui.col({ w: "full", maxW: 744, px: 20, pt: 8, pb: 20 }, body),
        ]),
        ui.col({ key: "foot", w: "full", shrink: false, px: 16, pt: 8, pb: 16, gap: 8 }, foot),
    ]);
};

module.exports = panel;
