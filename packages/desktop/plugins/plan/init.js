// Planning before any change: /plan or the composer's + menu chooses the agent that only reads and
// writes a plan. The plan shows in a tab beside the conversation, where the user changes and starts
// it. The service keeps it.

const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");

let _panel = null;
function getPanel() {
    return _panel || (_panel = require("./panel"));
}

const AGENT = "plan";
const TAB = "main";

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Sessions = ctx.GetService("Sessions");
    const Server = ctx.GetService("Server");
    const Layout = ctx.GetService("Layout");
    const Composer = ctx.GetService("Composer");
    const Dialog = ctx.GetService("Dialog");
    const Popover = ctx.GetService("Popover");
    const Toast = ctx.GetService("Toast");
    const changed = ctx.CreateSignal();
    // The agent to go back to.
    let before = "build";

    const planning = () => Composer.Agent() === AGENT;

    const env = {
        I18n,
        Server,
        Dialog,
        Toast,
        changed,
        planning,
        begin,
        // What the user is writing in each conversation, and the version it starts from.
        drafts: Object.create(null),
        route: (sid) => `/api/experimental/session/${Server.EncodeUri(sid)}/plan`,
        read: (sid) => Server.Resource(env.route(sid), changed.Version()),
        plan(sid) {
            const found = env.read(sid);
            return found.json && found.json.data ? found.json.data : null;
        },
        failed(res) {
            const told = res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
            Toast.Error(I18n.T("failed"), told);
        },
        edit(sid, plan) {
            const editor = ctx.CreateEditor(plan.text);
            editor.KeyPressed.Connect((key) => {
                if (key === "Escape") {
                    getPanel().leave(env, sid);
                } else {
                    getPanel().save(env, sid);
                }
            });
            env.drafts[sid] = { editor, from: plan.version, was: plan.text };
            changed.Fire();
            editor.Focus();
        },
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

    Server.OnEvent("plan.changed").Connect((event) => {
        changed.Fire();
        const here = Sessions.Routed();
        const sid = event.data && event.data.sessionID;
        if (event.data && event.data.by === "agent" && here != null && here.id === sid && !Layout.Narrow()) {
            open(sid);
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
        icon: "checklist",
        launcher: false,
        mobile: { title: I18n.T("title"), order: 60, kind: "menu", icon: "checklist" },
        render: (view, props) => getPanel().render(env, view, props),
    });

    ctx.AddComposerPill({
        id: "plan",
        order: 10,
        show(props) {
            const plan = props.sessionId && Sessions.Get(props.sessionId) ? env.plan(props.sessionId) : null;
            if (planning()) {
                return { label: I18n.T("planning"), icon: "checklist", tone: "accent" };
            }
            return plan != null && plan.started == null ? { label: I18n.T("ready"), icon: "checklist" } : null;
        },
        renderMenu(_, props) {
            const plan = Sessions.Get(props.sessionId) ? env.plan(props.sessionId) : null;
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
            return ui.col({ key: "plan-menu", w: "full", gap: 8, px: 8, pt: 4, pb: 8 }, [
                ui.text(I18n.T(planning() ? "about" : "ready.about"), { size: 12, lineHeight: 18, color: "text-muted", wrap: true }),
                ui.row({ gap: 6 }, [
                    ...(plan == null ? [] : [act("plan-open", I18n.T("open"), () => open(props.sessionId))]),
                    planning() ? act("plan-stop", I18n.T("stop"), stop) : act("plan-again", I18n.T("again"), begin),
                ]),
            ]);
        },
    });

    ctx.AddCommand({
        id: "toggle",
        title: I18n.T("command"),
        description: I18n.T("about"),
        keywords: "plan think first read only design steps",
        section: "session",
        slash: { name: "plan" },
        enabled: () => Composer.Active(),
        run: () => (planning() ? stop() : begin()),
    });

    ctx.AddCommand({
        id: "open",
        title: I18n.T("open"),
        keywords: "plan steps",
        section: "session",
        requiresSession: true,
        enabled: () => {
            const here = Sessions.Routed();
            return here != null && env.plan(here.id) != null;
        },
        run: () => open(Sessions.Routed().id),
    });

    ctx.AddMenuItem({
        menu: "composer.add",
        id: "add",
        title: I18n.T("menu"),
        icon: "checklist",
        when: () => !planning(),
        run: begin,
    });
});
