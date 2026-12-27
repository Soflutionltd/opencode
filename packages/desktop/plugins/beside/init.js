// Another conversation in a tab of the side region, beside the one on screen: "Open beside" in a
// conversation's menu, or the command that asks which one. A tab's instance is the conversation.

const plugin = require("@opencode/plugin");

let _panel = null;
function getPanel() {
    return _panel || (_panel = require("./panel"));
}

const TAB = "main";
// A reply in progress sends many events a second: the panel reads it again this often at most.
const PACE_S = 0.2;

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Sessions = ctx.GetService("Sessions");
    const Server = ctx.GetService("Server");
    const Layout = ctx.GetService("Layout");
    const Dialog = ctx.GetService("Dialog");
    const Toast = ctx.GetService("Toast");
    const env = {
        I18n,
        Sessions,
        Server,
        Toast,
        Tabs: ctx.GetService("Tabs"),
        changed: ctx.CreateSignal(),
        // How many times each conversation shown changed.
        versions: Object.create(null),
        editors: Object.create(null),
        focused: true,
        editor(sid) {
            if (env.editors[sid] === undefined) {
                const editor = ctx.CreateEditor("");
                editor.KeyPressed.Connect((key) => {
                    if (key === "Enter") {
                        getPanel().submit(env, sid);
                    }
                });
                env.editors[sid] = editor;
            }
            return env.editors[sid];
        },
        visible: (sid) => env.focused && Layout.PanelState(sid) === "visible",
        // Tells the service a finished conversation was seen, as opening it does.
        async seen(sid) {
            const path = `/api/session/${Server.EncodeUri(sid)}`;
            const read = await Server.RequestAsync("GET", path);
            const time = read.ok && read.json && read.json.data ? read.json.data.time : null;
            if (time && time.idle != null && !(time.viewed >= time.idle)) {
                await Server.RequestAsync("POST", `${path}/view`, { idle: time.idle });
            }
        },
    };
    const waiting = new Set();

    function bump(sid) {
        if (env.versions[sid] === undefined || waiting.has(sid)) {
            return;
        }
        waiting.add(sid);
        task.delay(PACE_S, () => {
            waiting.delete(sid);
            env.versions[sid] += 1;
            env.changed.Fire();
        });
    }

    function open(sid) {
        const here = Sessions.Routed();
        if (here == null || here.id === sid) {
            return;
        }
        if (Layout.PanelState(sid) !== "visible") {
            Layout.OpenPanel(TAB, { sessionId: here.id, instance: sid });
        }
        env.seen(sid);
    }

    // Only a conversation of the server on screen, and not the one on screen itself.
    function offered(session) {
        const here = Sessions.Routed();
        return here != null && session != null && session.id !== here.id && session.serverId === here.serverId && !session.parentId;
    }

    for (const family of ["session.", "permission.", "question.", "form."]) {
        Server.OnEvent(family).Connect((event) => {
            const sid = event.data && event.data.sessionID;
            if (!sid || env.versions[sid] === undefined) {
                return;
            }
            bump(sid);
            if (event.type === "session.execution.succeeded" && env.visible(sid)) {
                env.seen(sid);
            }
        });
    }
    // What happened while the connection was down was not announced.
    Server.Connected.Connect((up) => {
        if (up) {
            Object.keys(env.versions).forEach(bump);
        }
    });
    ctx.FocusChanged.Connect((focused) => {
        env.focused = focused;
        if (focused) {
            Object.keys(env.versions).filter(env.visible).forEach(env.seen);
        }
    });

    ctx.AddPanel({
        id: TAB,
        title: I18n.T("title"),
        icon: "comment",
        launcher: false,
        list: (_, ids) =>
            ids.map((sid) => {
                const session = Sessions.Get(sid);
                return { instance: sid, title: (session && session.title) || I18n.T("title") };
            }),
        render: (view, props) => getPanel().render(env, view, props),
        onFocus: (props) => {
            if (props.instance && !props.restored) {
                env.seen(props.instance);
            }
        },
        onClose: (props) => {
            if (props.instance) {
                delete env.versions[props.instance];
            }
        },
    });

    ctx.AddMenuItem({
        menu: "session.row",
        id: "open",
        title: I18n.T("open"),
        when: (sid) => !Layout.Narrow() && offered(Sessions.Get(sid)),
        run: open,
    });

    ctx.AddCommand({
        id: "pick",
        title: I18n.T("command"),
        description: I18n.T("command.description"),
        keywords: "split side by side two chats compare columns",
        section: "session",
        requiresSession: true,
        enabled: () => !Layout.Narrow(),
        run: async () => {
            const options = Sessions.List()
                .filter(offered)
                .sort((a, b) => (b.updated || 0) - (a.updated || 0))
                .map((session) => ({
                    value: session.id,
                    label: session.title || I18n.T("title"),
                    description: session.directory.slice(session.directory.lastIndexOf("/") + 1),
                }));
            if (options.length === 0) {
                Toast.Info(I18n.T("none"));
                return;
            }
            const picked = await Dialog.SelectAsync({ title: I18n.T("command"), options, placeholder: I18n.T("search") });
            if (picked) {
                open(picked);
            }
        },
    });
});
