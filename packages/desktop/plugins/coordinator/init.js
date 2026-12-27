// A large request shared between several agents: /coordinate or the composer's + menu chooses the
// agent that splits it. Its tasks show in a tab beside the conversation, with who is at work. The
// service keeps them.

const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");

let _panel = null;
function getPanel() {
    return _panel || (_panel = require("./panel"));
}

const AGENT = "coordinator";
const TAB = "main";

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Sessions = ctx.GetService("Sessions");
    const Server = ctx.GetService("Server");
    const Layout = ctx.GetService("Layout");
    const Composer = ctx.GetService("Composer");
    const Popover = ctx.GetService("Popover");
    const Toast = ctx.GetService("Toast");
    const changed = ctx.CreateSignal();
    const ICON = "branch-out";
    // The agent to go back to.
    let before = "build";
    // The subagents of the lists that were read.
    const known = new Set();

    const coordinating = () => Composer.Agent() === AGENT;
    const route = (sid) => `/api/experimental/session/${Server.EncodeUri(sid)}/tasks`;

    const env = {
        I18n,
        begin,
        coordinating,
        icon: ICON,
        tasks(sid) {
            const found = Server.Resource(route(sid), changed.Version());
            const tasks = found.json && Array.isArray(found.json.data) ? found.json.data : [];
            tasks.forEach((task) => task.sessionID && known.add(task.sessionID));
            return tasks;
        },
        see: (sid, child) => Layout.OpenPanel("beside:main", { sessionId: sid, instance: child }),
        async act(method, path, body) {
            const res = await Server.RequestAsync(method, path, body);
            if (!res.ok) {
                const told = res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
                Toast.Error(I18n.T("failed"), told);
            }
            changed.Fire();
        },
        stop: (child) => env.act("POST", `/api/session/${Server.EncodeUri(child)}/interrupt`, {}),
        clear: (sid) => env.act("DELETE", route(sid)),
    };

    function begin() {
        const now = Composer.Agent();
        if (now === AGENT) {
            return;
        }
        if (!Composer.SetAgent(AGENT)) {
            Toast.Error(I18n.T("unavailable"));
            return;
        }
        before = now || "build";
        Composer.Focus();
    }

    function stop() {
        if (!Composer.SetAgent(before)) {
            Composer.SetAgent("build");
        }
        Composer.Focus();
    }

    const open = (sid) => Layout.OpenPanel(TAB, { sessionId: sid });

    Server.OnEvent("tasks.changed").Connect((event) => {
        changed.Fire();
        const here = Sessions.Routed();
        const sid = event.data && event.data.sessionID;
        // Only the first list opens the tab: a tab the user closed stays closed.
        if (here == null || here.id !== sid || Layout.Narrow() || Layout.PanelState(TAB, sid) !== "closed" || opened.has(sid)) {
            return;
        }
        opened.add(sid);
        open(sid);
    });
    const opened = new Set();
    Server.OnEvent("session.execution.").Connect((event) => {
        if (event.data && known.has(event.data.sessionID)) {
            changed.Fire();
        }
    });
    Server.Connected.Connect((up) => {
        if (up) {
            changed.Fire();
        }
    });

    ctx.AddPanel({
        id: TAB,
        title: I18n.T("title"),
        description: I18n.T("about"),
        icon: ICON,
        launcher: false,
        mobile: { title: I18n.T("title"), order: 61, kind: "menu", icon: ICON },
        render: (view, props) => getPanel().render(env, view, props),
    });

    ctx.AddComposerPill({
        id: "tasks",
        order: 11,
        show(props) {
            const tasks = Sessions.Get(props.sessionId) ? env.tasks(props.sessionId) : [];
            const done = tasks.filter((task) => task.status === "done").length;
            if (tasks.length > 0 && (coordinating() || done < tasks.length)) {
                return { label: I18n.T("count", { done, count: tasks.length }), icon: ICON, tone: "accent" };
            }
            return coordinating() ? { label: I18n.T("coordinating"), icon: ICON, tone: "accent" } : null;
        },
        renderMenu(_, props) {
            const tasks = Sessions.Get(props.sessionId) ? env.tasks(props.sessionId) : [];
            const act = (key, text, run) =>
                ui.button({
                    key,
                    text,
                    size: "small",
                    onPress: () => {
                        Popover.Close();
                        run();
                    },
                });
            return ui.col({ key: "tasks-menu", w: "full", gap: 8, px: 8, pt: 4, pb: 8 }, [
                ui.text(I18n.T("about"), { size: 12, lineHeight: 18, color: "text-muted", wrap: true }),
                ui.row({ gap: 6 }, [
                    ...(tasks.length === 0 ? [] : [act("tasks-open", I18n.T("open"), () => open(props.sessionId))]),
                    coordinating() ? act("tasks-leave", I18n.T("leave"), stop) : act("tasks-again", I18n.T("again"), begin),
                ]),
            ]);
        },
    });

    ctx.AddCommand({
        id: "toggle",
        title: I18n.T("command"),
        description: I18n.T("about"),
        keywords: "coordinate agents parallel team split tasks",
        section: "session",
        slash: { name: "coordinate" },
        enabled: () => Composer.Active(),
        run: () => (coordinating() ? stop() : begin()),
    });

    ctx.AddCommand({
        id: "open",
        title: I18n.T("open"),
        keywords: "tasks agents",
        section: "session",
        requiresSession: true,
        enabled: () => {
            const here = Sessions.Routed();
            return here != null && env.tasks(here.id).length > 0;
        },
        run: () => open(Sessions.Routed().id),
    });

    ctx.AddMenuItem({
        menu: "composer.add",
        id: "add",
        title: I18n.T("menu"),
        icon: ICON,
        when: () => !coordinating(),
        run: begin,
    });
});
