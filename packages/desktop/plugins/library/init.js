// The library: skills and MCP servers to discover, read and install, as a page of the window's
// width. The service keeps the catalog, ranks it and changes what is installed (`library.rs`): this
// only asks it for what shows. The page's code loads the first time it opens.

const plugin = require("@opencode/plugin");

const ROOT = "/api/experimental/library";
const PAGE = 40;
// What a server needs at most: editors must exist before the page draws.
const FIELDS = 6;
const SIGN_IN = 300;

module.exports = plugin.defineWindow((ctx) => {
    const I18n = ctx.GetService("I18n");
    const Server = ctx.GetService("Server");
    const Sessions = ctx.GetService("Sessions");
    const Tabs = ctx.GetService("Tabs");
    const Dialog = ctx.GetService("Dialog");
    const Toast = ctx.GetService("Toast");
    const Layout = ctx.GetService("Layout");
    const System = ctx.GetService("System");
    const Workspace = ctx.GetService("Workspace");
    const drawn = ctx.CreateSignal();
    const changed = ctx.CreateSignal();
    const fresh = ctx.CreateSignal();
    const search = ctx.CreateEditor("");
    const name = ctx.CreateEditor("");
    const address = ctx.CreateEditor("");
    const fields = Array.from({ length: FIELDS }, () => ctx.CreateEditor(""));
    const state = {
        tab: "home",
        category: null,
        sort: "stars",
        // The open folder of the user's own, and whether the group of the week is open.
        folder: null,
        group: false,
        // What the figures are of.
        days: 30,
        project: false,
        allFigures: false,
        shownReasons: null,
        // The page of the statistics.
        stats: "limits",
        spentDays: 30,
        spentProject: null,
        spentBy: "all",
        spentAll: false,
        // When the limits were last asked for, and whether that goes on.
        renewed: 0,
        reading: false,
        // The item whose page shows, over the list it was opened from.
        open: [],
        shown: PAGE,
        text: "",
        busy: new Set(),
        // What the dialog is about.
        asked: null,
        scope: "all",
    };
    let parts = null;
    let typing = null;

    // The project of the conversation, wherever the page was opened from.
    const folder = () => {
        const session = Sessions.Routed();
        if (session != null) {
            return session.directory;
        }
        const active = Tabs.List().find((tab) => tab.active);
        return active == null || active.directory === "" ? null : active.directory;
    };

    function route(path, query = {}) {
        const all = { ...query };
        const own = folder();
        if (own != null) {
            all["location[directory]"] = own;
        }
        const given = Object.keys(all).filter((key) => all[key] != null && all[key] !== "");
        const words = given.map((key) => `${Server.EncodeUri(key)}=${Server.EncodeUri(String(all[key]))}`);
        return `${ROOT}${path}${words.length > 0 ? `?${words.join("&")}` : ""}`;
    }

    const read = (path, query) => Server.Resource(route(path, query), changed.Version());

    function draw() {
        drawn.Fire();
    }

    // The makers are asked for the limits: the page shows what is known meanwhile.
    async function renew(age) {
        if (state.reading) {
            return;
        }
        state.reading = true;
        state.renewed = Date.now();
        draw();
        try {
            const res = await Server.RequestAsync("GET", `/api/experimental/limits?age=${age}`, null, { timeout: 45 });
            if (res.ok) {
                state.problems = Object.fromEntries(res.json.data.map((own) => [own.credentialID, own.problem]));
            }
        } finally {
            state.reading = false;
            fresh.Fire();
            draw();
        }
    }

    function limits() {
        if (Date.now() - state.renewed > 60000) {
            task.spawn(renew, 60);
        }
        const found = Server.Resource("/api/experimental/limits?projects=true", fresh.Version());
        if (found.json == null || found.json.data == null) {
            return found;
        }
        // Only a reading says what is wrong.
        const problems = state.problems || {};
        return { ...found, json: { data: found.json.data.map((own) => ({ ...own, problem: problems[own.credentialID] })) } };
    }

    const spent = () => Server.Resource(`/api/experimental/spent?days=${state.spentDays}${state.spentProject == null ? "" : `&project=${Server.EncodeUri(state.spentProject)}`}`, fresh.Version());

    async function save(name, text) {
        if (await Workspace.SaveFileAsAsync(name, text)) {
            Toast.Success(I18n.T("spent.exported"), name);
        }
    }

    function show(change) {
        Object.assign(state, { shown: PAGE }, change);
        draw();
    }

    // The service says why in a word the page has a text for.
    function told(res) {
        const reason = res.json == null ? null : res.json.reason;
        if (reason != null && I18n.Has(`why.${reason}`)) {
            return I18n.T(`why.${reason}`);
        }
        return res.json != null && typeof res.json.message === "string" ? res.json.message : res.error || "";
    }

    async function send(method, body) {
        const res = await Server.RequestAsync(method, route("/installed"), body);
        changed.Fire();
        return res;
    }

    async function during(id, work) {
        if (state.busy.has(id)) {
            return;
        }
        state.busy.add(id);
        draw();
        try {
            await work();
        } finally {
            state.busy.delete(id);
            draw();
        }
    }

    const target = (kind, row) => ({ kind, key: row.key, scope: row.scope });

    async function remove(kind, row, title) {
        await during(row.key, async () => {
            let res = await send("DELETE", target(kind, row));
            if (res.json != null && res.json.reason === "changed") {
                const sure = await Dialog.ConfirmAsync({
                    title: I18n.T("remove.title", { name: title }),
                    body: I18n.T("remove.changed"),
                    confirmLabel: I18n.T("remove"),
                    cancelLabel: I18n.T("cancel"),
                    destructive: true,
                });
                if (!sure) {
                    return;
                }
                res = await send("DELETE", { ...target(kind, row), force: true });
            }
            if (!res.ok) {
                Toast.Error(I18n.T("failed"), told(res));
                return;
            }
            Toast.Info(I18n.T("removed", { name: title }));
        });
    }

    async function turn(kind, row, on) {
        await during(row.key, async () => {
            const res = await send("PATCH", { ...target(kind, row), on });
            if (!res.ok) {
                Toast.Error(I18n.T("failed"), told(res));
            }
        });
    }

    // The page of the service opens in the user's browser, then this waits for the account.
    async function signIn(live, title) {
        const id = Server.EncodeUri(live.integrationID);
        const own = folder();
        const place = own == null ? "" : `?location%5Bdirectory%5D=${Server.EncodeUri(own)}`;
        const known = await Server.RequestAsync("GET", `/api/integration/${id}${place}`);
        const methods = known.ok ? known.json.data.methods || [] : [];
        const method = methods.find((item) => item.type === "oauth");
        const path = `/api/integration/${id}/connect/oauth`;
        const started = method == null ? known : await Server.RequestAsync("POST", `${path}${place}`, { methodID: method.id });
        if (method == null || !started.ok) {
            Toast.Error(I18n.T("signIn.failed", { name: title }), told(started));
            return;
        }
        const { attemptID, url } = started.json.data;
        System.OpenExternal(url);
        Toast.Info(I18n.T("signIn.waiting", { name: title }), I18n.T("signIn.about"));
        for (let waited = 0; waited < SIGN_IN; waited += 2) {
            await task.wait(2);
            const now = await Server.RequestAsync("GET", `${path}/${Server.EncodeUri(attemptID)}${place}`);
            const status = now.ok ? now.json.data.status : "failed";
            if (status === "pending") {
                continue;
            }
            changed.Fire();
            if (status === "complete") {
                Toast.Success(I18n.T("connected", { name: title }));
            } else {
                Toast.Error(I18n.T("signIn.failed", { name: title }), now.ok ? now.json.data.message || "" : told(now));
            }
            return;
        }
    }

    // A server that was just added says within some seconds whether it wants an account.
    // One of a plugin has no place of its own.
    async function settle(key, scope, title) {
        for (let tries = 0; tries < 15; tries += 1) {
            const res = await Server.RequestAsync("GET", route("/installed"));
            const rows = res.ok ? res.json.servers : [];
            const row = rows.find((own) => own.key === key && (own.scope === scope || own.origin === "plugin"));
            const status = row == null || row.live == null ? "pending" : row.live.status.status;
            if (status === "needs_auth" && row.live.integrationID != null) {
                changed.Fire();
                await signIn(row.live, title);
                return;
            }
            if (status === "connected") {
                changed.Fire();
                Toast.Success(I18n.T("connected", { name: title }));
                return;
            }
            if (status === "failed") {
                changed.Fire();
                Toast.Error(I18n.T("signIn.failed", { name: title }), row.live.status.error || "");
                return;
            }
            await task.wait(1);
        }
        changed.Fire();
    }

    async function add(item, scope, values, force) {
        await during(item.id, async () => {
            const body = { kind: "item", of: item.kind, id: item.id, scope, values, force: force === true };
            const res = await send("POST", body);
            if (res.json != null && res.json.reason === "changed") {
                const sure = await Dialog.ConfirmAsync({
                    title: I18n.T("update.title", { name: item.name }),
                    body: I18n.T("update.changed"),
                    confirmLabel: I18n.T("update"),
                    cancelLabel: I18n.T("cancel"),
                    destructive: true,
                });
                if (sure) {
                    state.busy.delete(item.id);
                    await add(item, scope, values, true);
                }
                return;
            }
            if (!res.ok) {
                Toast.Error(I18n.T("failed"), told(res));
                return;
            }
            if (item.kind === "mcp") {
                task.spawn(settle, res.json.key, scope, item.name);
                return;
            }
            if (item.plugin != null) {
                Object.keys(item.plugin.servers).forEach((key) => task.spawn(settle, key, scope, key));
            }
            Toast.Show({
                title: I18n.T("added", { name: item.name }),
                variant: "success",
                actions: [{ label: I18n.T("undo"), run: () => remove(item.kind, { key: res.json.key, scope }, item.name) }],
            });
        });
    }

    async function ask(item) {
        if (item.blocked) {
            Toast.Info(I18n.T("blocked"), I18n.T("why.blocked"));
            return;
        }
        fields.forEach((field) => field.SetText(""));
        state.scope = "all";
        state.asked = { item, needs: [] };
        if (item.kind !== "skill") {
            // Its needs come with the whole item.
            const res = await Server.RequestAsync("GET", route("/item", { kind: item.kind, id: item.id }));
            if (!res.ok) {
                Toast.Error(I18n.T("failed"), told(res));
                return;
            }
            const needs = (res.json.plugin || res.json.server).needs || [];
            if (needs.length > FIELDS) {
                Toast.Error(I18n.T("failed"), I18n.T("why.many"));
                return;
            }
            state.asked = { item: res.json, needs };
        }
        Dialog.Open("add");
        draw();
    }

    function confirm() {
        const { item, needs } = state.asked;
        const values = {};
        needs.forEach((need, at) => {
            values[need.name] = fields[at].Text().trim();
        });
        if (needs.some((need) => values[need.name] === "")) {
            Toast.Info(I18n.T("why.needs"));
            return;
        }
        Dialog.Close();
        fields.forEach((field) => field.SetText(""));
        task.spawn(add, item, state.scope, values, false);
    }

    async function own() {
        const title = name.Text().trim();
        const res = await send("POST", { kind: "mcp", name: title, url: address.Text().trim(), scope: state.scope });
        if (!res.ok) {
            Toast.Error(I18n.T("failed"), told(res));
            return;
        }
        Dialog.Close();
        await settle(res.json.key, state.scope, title);
    }

    async function pick() {
        const path = await Workspace.PickDirectoryAsync({ title: I18n.T("own.folder") });
        if (path == null) {
            return;
        }
        const res = await send("POST", { kind: "skill", path, scope: state.scope });
        if (!res.ok) {
            Toast.Error(I18n.T("failed"), told(res));
            return;
        }
        Dialog.Close();
        Toast.Success(I18n.T("added", { name: res.json.key }));
    }

    async function arrange(change) {
        const res = await Server.RequestAsync("POST", route("/folders"), change);
        changed.Fire();
        if (!res.ok) {
            Toast.Error(I18n.T("failed"), told(res));
            return null;
        }
        return res.json;
    }

    const naming = (title, initial) => Dialog.PromptAsync({ title, initial, placeholder: I18n.T("folder.name"), confirmLabel: I18n.T("folder.save"), cancelLabel: I18n.T("cancel") });

    async function make() {
        const title = await naming(I18n.T("folder.make"), "");
        const done = title == null || title.trim() === "" ? null : await arrange({ action: "make", name: title });
        if (done != null) {
            show({ folder: done.id });
        }
    }

    async function rename(folder) {
        const title = await naming(I18n.T("folder.rename"), folder.name);
        if (title != null && title.trim() !== "" && title !== folder.name) {
            await arrange({ action: "rename", id: folder.id, name: title });
        }
    }

    async function discard(folder) {
        const sure = await Dialog.ConfirmAsync({ title: I18n.T("folder.remove.title", { name: folder.name }), body: I18n.T("folder.remove.about"), confirmLabel: I18n.T("folder.remove"), cancelLabel: I18n.T("cancel"), destructive: true });
        if (sure) {
            await arrange({ action: "remove", id: folder.id });
        }
    }

    async function move(kind, row, options) {
        const to = await Dialog.SelectAsync({ title: I18n.T("move"), options, value: row.folder });
        if (to != null && to !== row.folder) {
            await arrange({ action: "move", of: kind, key: row.key, to });
        }
    }

    // The agent looks into it in a new conversation. The user reads what is asked, then sends it.
    async function repair(own, title) {
        const place = folder() || (await Workspace.PickDirectoryAsync({ title: I18n.T("figures.where") }));
        if (place == null) {
            return;
        }
        const failures = own.reasons.map((reason) => `- ${reason.tool} (${reason.count}): ${reason.text}`).join("\n");
        Layout.NewDraft(place, I18n.T("figures.prompt", { name: title, calls: own.calls, failed: own.failures, failures }));
    }

    const model = {
        make, rename, discard, move, repair, limits, spent, save,
        renew: () => task.spawn(renew, 5),
        visit: (sessionId) => Tabs.Open({ sessionId }),
        I18n, state, drawn, search, name, address, fields, System, read, show, folder, ask, confirm, remove, turn, own, pick,
        signIn: (live, title) => task.spawn(signIn, live, title),
        update: (item, scope) => add(item, scope, {}, false),
        add: () => {
            name.SetText("");
            address.SetText("");
            state.scope = "all";
            Dialog.Open("own");
            draw();
        },
        refresh: () => changed.Fire(),
        close: () => Dialog.Close(),
        open: (item) => show({ open: [...state.open, { kind: item.kind, id: item.id }] }),
        back: () => show({ open: state.open.slice(0, -1) }),
    };

    function views() {
        parts = parts || require("./view.js").create(model);
        return parts;
    }

    // The search waits for a pause in the typing.
    search.Changed.Connect(() => {
        if (typing != null) {
            task.cancel(typing);
        }
        typing = task.delay(0.2, () => {
            typing = null;
            const text = search.Text().trim();
            if (text !== state.text) {
                show({ text, open: [] });
            }
        });
        draw();
    });
    Server.OnEvent("library.updated").Connect(() => changed.Fire());
    Server.OnEvent("mcp.status.changed").Connect(() => changed.Fire());
    Server.OnEvent("skill.updated").Connect(() => changed.Fire());
    Server.Connected.Connect((up) => {
        if (up) {
            changed.Fire();
        }
    });

    ctx.AddSettingsPage({
        id: "library",
        title: I18n.T("title"),
        description: I18n.T("about"),
        icon: "extensions",
        wide: true,
        entries: [{ id: "library", title: I18n.T("title"), keywords: "skills mcp plugins extensions store connectors folders statistics" }],
        renderActions: () => views().header(),
        render: (_view, props) => views().page(props.width || 1120),
    });
    // What is left of each plan, what was used, and how the extensions do.
    ctx.AddSettingsPage({
        id: "statistics",
        title: I18n.T("figures"),
        description: I18n.T("statistics.about"),
        icon: "status",
        entries: [
            { id: "limits", title: I18n.T("limits"), description: I18n.T("figures"), keywords: "quota limits plan subscription week reset usage" },
            { id: "spent", title: I18n.T("spent"), description: I18n.T("figures"), keywords: "tokens usage consumption cost value models projects" },
            { id: "calls", title: I18n.T("statistics.calls"), description: I18n.T("figures"), keywords: "statistics calls failures mcp skills" },
        ],
        render: (_view, props) => views().statistics(props.target),
    });
    ctx.AddDialog({ id: "add", title: I18n.T("add.title"), size: "normal", render: () => views().adding() });
    ctx.AddDialog({ id: "own", title: I18n.T("own.title"), size: "normal", render: () => views().owning() });
    ctx.AddCommand({
        id: "open",
        title: I18n.T("command"),
        run: () => Layout.OpenSettings("library"),
    });
    ctx.AddCommand({
        id: "limits",
        title: I18n.T("limits.command"),
        keywords: "quota usage tokens statistics",
        run: () => {
            show({ stats: "limits" });
            Layout.OpenSettings("statistics");
        },
    });
});
