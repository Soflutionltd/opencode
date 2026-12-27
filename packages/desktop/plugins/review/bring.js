// The work of a copy of the project (a worktree), brought to the project itself as changes to
// commit there. Nothing shows in the project's own folder.

const ui = require("@opencode/ui");

const bring = {};

function route(env, directory) {
    return `/api/experimental/vcs/bring?location%5Bdirectory%5D=${env.Server.EncodeUri(directory)}`;
}

async function send(env, directory, body) {
    const res = await env.Server.RequestAsync("POST", route(env, directory), body);
    env.brought.Fire();
    if (!res.ok) {
        const told = res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
        env.Toast.Error(env.I18n.T("bring.failed"), told);
        return null;
    }
    return res.json != null ? res.json.data : null;
}

bring.bar = function (env, sid, doc) {
    const session = env.Sessions.Get(sid);
    if (session == null || !session.directory) {
        return null;
    }
    const directory = session.directory;
    const read = env.Server.Resource(route(env, directory), `${env.brought.Version()}:${doc.Version()}`);
    const own = read.json != null && typeof read.json === "object" ? read.json.data : null;
    if (own == null) {
        return null;
    }
    const T = env.I18n.T;
    const count = own.files.length;
    const last = env.lastBrought[sid];
    const there = own.state === "there";
    const told = there ? T("bring.there") : own.state === "conflict" ? T("bring.conflict") : T("bring.ready", { count });
    const actions = [];
    if (there && last != null) {
        actions.push(
            ui.button({
                key: "bring-return",
                text: T("bring.return"),
                size: "small",
                variant: "ghost-muted",
                shrink: false,
                onPress: async () => {
                    delete env.lastBrought[sid];
                    await send(env, directory, { action: "return", base: last.base, tree: last.tree });
                },
            })
        );
    } else if (own.state === "ready") {
        actions.push(
            ui.button({
                key: "bring-start",
                text: T("bring.start"),
                help: own.directory,
                size: "small",
                variant: "neutral",
                shrink: false,
                onPress: async () => {
                    const done = await send(env, directory, { action: "bring" });
                    if (done != null) {
                        env.lastBrought[sid] = done;
                        env.brought.Fire();
                    }
                },
            })
        );
    }
    return ui.col({ key: "bring", w: "full", shrink: false, fill: "bg-base" }, [
        ui.row({ key: "bring-head", w: "full", minH: 40, pl: 16, pr: 8, py: 8, gap: 8, align: "center", shrink: false }, [
            ui.text(told, {
                size: 13,
                weight: "regular",
                lineHeight: 16,
                tracking: -0.04,
                color: own.state === "conflict" ? "status-warning" : "text-muted",
                wrap: true,
                grow: 1,
                shrink: true,
                minW: 0,
            }),
            ...actions,
        ]),
        ui.divider({ color: "border-base" }),
    ]);
};

module.exports = bring;
