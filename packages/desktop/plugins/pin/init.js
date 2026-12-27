// The skills pinned to a conversation: a pill over its composer names them, its popover unpins
// them, and a command, the composer's + menu or /pin adds one. The service keeps them.

const plugin = require("@opencode/plugin");
const ui = require("@opencode/ui");

const MOST = 10;

// Descriptions are written for the model: their beginning is enough to tell skills apart.
function short(text) {
    return text && text.length > 110 ? `${text.slice(0, 109).trimEnd()}…` : text;
}

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Sessions = ctx.GetService("Sessions");
    const Server = ctx.GetService("Server");
    const Dialog = ctx.GetService("Dialog");
    const Popover = ctx.GetService("Popover");
    const Toast = ctx.GetService("Toast");
    const changed = ctx.CreateSignal();

    const route = (sid) => `/api/experimental/session/${Server.EncodeUri(sid)}/skills`;

    function read(sid) {
        const found = Server.Resource(route(sid), changed.Version());
        return found.json && Array.isArray(found.json.data) ? found.json.data : [];
    }

    function failed(res) {
        const told = res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
        Toast.Error(I18n.T("failed"), told);
    }

    // The newest list is read first: another window may have changed it.
    async function change(sid, edit) {
        const now = await Server.RequestAsync("GET", route(sid));
        if (!now.ok) {
            failed(now);
            return;
        }
        const res = await Server.RequestAsync("PUT", route(sid), { skills: edit(now.json.data.map((skill) => skill.id)) });
        if (!res.ok) {
            failed(res);
        }
        changed.Fire();
    }

    async function pick() {
        const session = Sessions.Routed();
        if (session == null) {
            return;
        }
        const folder = `?location%5Bdirectory%5D=${Server.EncodeUri(session.directory)}`;
        const [known, own] = await Promise.all([
            Server.RequestAsync("GET", `/api/skill${folder}`),
            Server.RequestAsync("GET", route(session.id)),
        ]);
        if (!known.ok || !own.ok) {
            failed(known.ok ? own : known);
            return;
        }
        const pinned = new Set(own.json.data.map((skill) => skill.id));
        if (pinned.size >= MOST) {
            Toast.Info(I18n.T("most", { count: MOST }));
            return;
        }
        const options = known.json.data
            .filter((skill) => !pinned.has(skill.id))
            .map((skill) => ({ value: skill.id, label: skill.name || skill.id, description: short(skill.description) }))
            .sort((a, b) => a.label.localeCompare(b.label));
        if (options.length === 0) {
            Toast.Info(I18n.T("none"));
            return;
        }
        const id = await Dialog.SelectAsync({ title: I18n.T("command"), body: I18n.T("about"), options, placeholder: I18n.T("search") });
        if (id) {
            await change(session.id, (ids) => [...ids, id]);
        }
    }

    Server.OnEvent("skills.pinned").Connect(() => changed.Fire());
    Server.Connected.Connect((up) => {
        if (up) {
            changed.Fire();
        }
    });

    ctx.AddComposerPill({
        id: "skills",
        order: 20,
        show(props) {
            const skills = props.sessionId ? read(props.sessionId) : [];
            if (skills.length === 0) {
                return null;
            }
            const label = skills.length === 1 ? skills[0].name : I18n.T("count", { count: skills.length });
            return { label, icon: "graduation-cap", tone: "accent" };
        },
        renderMenu(_, props) {
            const rows = read(props.sessionId).map((skill) =>
                ui.row({ key: `pin-${skill.id}`, w: "full", h: 28, gap: 8, align: "center" }, [
                    ui.text(skill.missing ? I18n.T("missing", { name: skill.name }) : skill.name, {
                        size: 13,
                        lineHeight: 16,
                        color: skill.missing ? "text-muted" : "text-chrome",
                        truncate: true,
                        grow: 1,
                        shrink: true,
                        minW: 0,
                    }),
                    ui.button({
                        key: `unpin-${skill.id}`,
                        text: I18n.T("unpin"),
                        label: I18n.T("unpinName", { name: skill.name }),
                        size: "small",
                        variant: "ghost-muted",
                        shrink: false,
                        onPress: () => change(props.sessionId, (ids) => ids.filter((id) => id !== skill.id)),
                    }),
                ])
            );
            return ui.col({ key: "pins", w: "full", gap: 4, px: 8, pt: 4, pb: 8 }, [
                ui.text(I18n.T("about"), { size: 12, lineHeight: 18, color: "text-muted", wrap: true }),
                ...rows,
                ui.row({ pt: 4 }, [
                    ui.button({
                        key: "pin-more",
                        text: I18n.T("more"),
                        size: "small",
                        onPress: () => {
                            Popover.Close();
                            return pick();
                        },
                    }),
                ]),
            ]);
        },
    });

    ctx.AddCommand({
        id: "add",
        title: I18n.T("command"),
        description: I18n.T("about"),
        keywords: "skill always keep instructions stick",
        section: "session",
        requiresSession: true,
        slash: { name: "pin" },
        run: () => pick(),
    });

    ctx.AddMenuItem({
        menu: "composer.add",
        id: "add",
        title: I18n.T("menu"),
        icon: "graduation-cap",
        when: () => Sessions.Routed() != null,
        run: () => pick(),
    });
});
