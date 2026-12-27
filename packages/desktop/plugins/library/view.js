// What the library shows. Everything comes from the service a page at a time, and pictures load as
// they are drawn.

const ui = require("@opencode/ui");

const CATEGORIES = [
    ["design", "#d6457a"],
    ["development", "#3673e0"],
    ["testing", "#2e9d68"],
    ["security", "#d9822b"],
    ["data", "#7a56d8"],
    ["cloud", "#2596b8"],
    ["writing", "#8a7355"],
];
const SORTS = ["stars", "installs", "rising"];
const GOLD = ui.hex("#f0b429");
const PAGE = 40;
// The service's own limit for one answer.
const MOST = 200;

exports.create = (model) => {
    const { I18n, state, drawn, search, name, address, fields, read, show } = model;
    const t = (key, args) => I18n.T(key, args);
    const compact = (value) => I18n.Number(value, { notation: "compact", maxFraction: value < 10000 ? 1 : 0 });

    const words = (content, size, props) => ui.text(content, { size, lineHeight: Math.round(size * 1.4), color: "text-strong", ...props });
    const quiet = (content, props) => words(content, 12, { color: "text-weak", ...props });
    const line = { truncate: true, shrink: true, minW: 0 };

    function picture(item, size) {
        const radius = Math.round(size * 0.24);
        const letter = ui.box({ w: size, h: size, center: true, fill: "surface-2", radius, shrink: false }, [
            words((item.name || "?").slice(0, 1).toUpperCase(), Math.round(size * 0.42), { weight: "semibold", color: "text-weak" }),
        ]);
        if (item.icon == null) {
            return letter;
        }
        return ui.image({ src: item.icon, w: size, h: size, radius, fit: "cover", placeholder: "surface-2", shrink: false }, letter);
    }

    const seal = (item, size) => (item.official ? [ui.icon("library:seal", { size, color: "accent", shrink: false, help: t("official") })] : []);

    function stars(item) {
        if (!item.stars) {
            return [];
        }
        return [
            ui.row({ gap: 3, align: "center", shrink: false }, [
                ui.icon("library:star", { size: 11, color: GOLD }),
                quiet(compact(item.stars), { tabular: true, noWrap: true }),
            ]),
        ];
    }

    // One button says the state: to add, at work, or there.
    function get(item, large) {
        const there = item.installed != null;
        const text = there ? t("open") : t(item.kind === "mcp" ? "connect" : "get");
        return ui.button({
            key: `get-${item.kind}-${item.id}`,
            text,
            label: `${text} ${item.name}`,
            size: large ? "large" : "normal",
            variant: there ? "neutral" : large ? "primary" : "outline",
            loading: state.busy.has(item.id),
            shrink: false,
            onPress: () => {
                if (!there) {
                    task.spawn(model.ask, item);
                } else if (large) {
                    show({ tab: "mine", open: [], text: "" });
                } else {
                    model.open(item);
                }
            },
        });
    }

    function row(item, { size = 42, rank, about, ends = [] } = {}) {
        const label = [words(item.name, 13, { weight: "semibold", ...line }), ...seal(item, 13)];
        return ui.row(
            {
                key: `row-${item.kind}-${item.id}`,
                w: "full", gap: 12, py: 9, px: 8, align: "center", radius: 10, role: "button", label: item.name,
                hover: "surface-hover", press: "surface-press", focusable: true, minW: 0,
                onPress: () => model.open(item),
            },
            [
                ...(rank == null ? [] : [quiet(String(rank), { w: 24, textAlign: "center", tabular: true, shrink: false, color: "text-weaker" })]),
                picture(item, size),
                ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [
                    ui.row({ gap: 5, align: "center", minW: 0 }, label),
                    typeof about === "object" ? about : quiet(about || item.about, line),
                ]),
                ...ends,
                get(item, false),
            ],
        );
    }

    const card = (children, props) => ui.col({ w: "full", pad: 18, gap: 10, radius: 16, fill: "surface-1", border: "border-weak", minW: 0, ...props }, children);

    function heading(title, about, more) {
        return ui.row({ w: "full", gap: 8, align: "center" }, [
            words(title, 17, { weight: "bold", role: "heading", shrink: false }),
            ...(about == null ? [] : [quiet(about, line)]),
            ui.spacer(),
            ...(more == null ? [] : [ui.button({ text: t("all"), label: `${t("all")} ${title}`, variant: "ghost", size: "small", shrink: false, onPress: more })]),
        ]);
    }

    const grid = (items, cols, build) => ui.row({ w: "full", cols, gap: 6, wrap: true }, items.map(build));

    // What stands in for an answer that is not there.
    function waiting(found, retry) {
        if (found.error != null || found.status === "error") {
            return ui.col({ w: "full", py: 80, gap: 10, align: "center" }, [
                words(t("offline"), 15, { weight: "semibold" }),
                quiet(t("offline.about")),
                ui.button({ text: t("retry"), variant: "outline", onPress: retry }),
            ]);
        }
        return ui.row({ w: "full", py: 100, center: true }, [ui.loader({ label: t("loading") })]);
    }

    function category(id, color, on) {
        return ui.row(
            {
                key: `category-${id}`, h: 30, px: 10, gap: 6, align: "center", radius: 15, role: "button", label: t(`category.${id}`), focusable: true, shrink: false,
                selected: on, fill: on ? "accent-subtle" : "surface-1", border: on ? "accent" : "border-weak", hover: "surface-hover",
                onPress: () => show({ category: on ? null : id, tab: state.tab === "home" ? "skill" : state.tab, open: [] }),
            },
            [ui.icon(`library:${id}`, { size: 14, color: ui.hex(color) }), words(t(`category.${id}`), 12, { weight: "medium", noWrap: true })],
        );
    }

    function home(width) {
        const found = read("");
        if (found.json == null || found.json.skills == null) {
            return waiting(found, model.refresh);
        }
        const { topics, picks, rising, skills, servers } = found.json;
        const project = (model.folder() || "").split("/").pop();
        const suited = picks.length > 0
            ? card([
                ui.row({ gap: 6, align: "center" }, [ui.icon("folder", { size: 14, color: "accent" }), quiet(project, { weight: "semibold", color: "text-interactive", ...line })]),
                words(t("picked"), 21, { weight: "bold", role: "heading" }),
                quiet(t("picked.about", { topics: I18n.List(topics.slice(0, 4)) }), { wrap: true }),
                ui.col({ w: "full" }, picks.slice(0, 4).map((item) => row(item, { about: t("picked.for", { topic: item.topic, about: item.about }) }))),
            ], { grow: 1, w: width >= 760 ? "50%" : "full" })
            : null;
        const climbing = card([
            ui.row({ gap: 6, align: "center" }, [ui.icon("library:rising", { size: 14, color: "status-success" }), quiet(t("weeks"), { weight: "semibold", ...line })]),
            words(t("rising"), 21, { weight: "bold", role: "heading" }),
            quiet(t("rising.about"), { wrap: true }),
            suited == null
                ? grid(rising.slice(0, 6), width >= 600 ? 2 : 1, (item) => row(item, { about: t("growth", { count: item.growth }) }))
                : ui.col({ w: "full" }, rising.slice(0, 4).map((item) => row(item, { about: t("growth", { count: item.growth }) }))),
        ], { grow: 1, w: suited == null || width < 760 ? "full" : "50%" });
        const beside = width >= 760;
        const best = (item, at) => row(item, {
            rank: at + 1,
            about: ui.row({ gap: 6, align: "center", minW: 0 }, [...stars(item), quiet(item.publisher || "", line)]),
        });
        const tile = (item) => ui.col(
            {
                key: `tile-${item.id}`, align: "center", gap: 9, py: 18, px: 10, radius: 14, fill: "surface-1", border: "border-weak", hover: "surface-hover", minW: 0,
                role: "button", label: item.name, focusable: true, onPress: () => model.open(item),
            },
            [picture(item, 52), words(item.name, 13, { weight: "semibold", ...line }), get(item, false)],
        );
        return ui.col({ w: "full", gap: 34 }, [
            ui[beside ? "row" : "col"]({ w: "full", gap: 14, align: "stretch" }, suited == null ? [climbing] : [suited, climbing]),
            ui.col({ w: "full", gap: 10 }, [heading(t("best"), t("best.about"), () => show({ tab: "skill", category: null, sort: "stars" })), grid(skills, width >= 940 ? 3 : width >= 600 ? 2 : 1, best)]),
            ui.col({ w: "full", gap: 12 }, [
                heading(t("tools"), t("tools.about"), () => show({ tab: "mcp", category: null })),
                ui.row({ w: "full", cols: width >= 940 ? 6 : width >= 600 ? 4 : 3, gap: 10, wrap: true }, servers.map(tile)),
            ]),
            ui.col({ w: "full", gap: 12 }, [heading(t("categories")), ui.row({ w: "full", gap: 8, wrap: true }, CATEGORIES.map(([id, color]) => category(id, color, false)))]),
        ]);
    }

    function list(kind, width) {
        const found = read("/items", {
            kind, category: state.category, sort: kind === "mcp" || kind === "plugin" ? "stars" : state.sort, text: state.text, limit: Math.min(state.shown, MOST),
        });
        const items = found.json == null ? null : found.json.items;
        const chosen = ui.row({ w: "full", gap: 8, wrap: true }, [
            ...CATEGORIES.map(([id, color]) => category(id, color, state.category === id)),
        ]);
        if (items == null) {
            return ui.col({ w: "full", gap: 16 }, [chosen, waiting(found, model.refresh)]);
        }
        const figures = (item) => (item.kind === "skill" && width >= 700 ? [
            ui.box({ w: 74, h: 24, shrink: false }, item.weeks.length > 2 ? [ui.chart({ kind: "sparkline", height: 24, series: [{ values: item.weeks, color: "accent" }] })] : []),
            quiet(t("installs", { count: compact(item.installs) }), { w: 112, textAlign: "end", noWrap: true, shrink: false, tabular: true }),
        ] : []);
        const about = (item) => ui.row({ gap: 8, align: "center", minW: 0 }, [
            ...stars(item),
            quiet(item.more > 0 && state.sort === "stars" && item.kind === "skill" && state.text === "" ? t("more", { publisher: item.publisher, count: item.more }) : item.publisher || "", { ...line, color: "text-weaker" }),
            ...(width >= 700 ? [quiet(item.about, { ...line, grow: 1 })] : []),
        ]);
        const rows = items.map((item, at) => row(item, { rank: at + 1, about: about(item), ends: figures(item) }));
        const total = found.json.total;
        return ui.col({ w: "full", gap: 14 }, [
            chosen,
            ui.row({ w: "full", h: 28, gap: 8, align: "center", pl: 8 }, [
                quiet(t(state.text === "" ? "total" : "results", { count: I18n.Number(total) })),
                ui.spacer(),
                ...(kind === "skill" ? [ui.select({
                    w: 190, value: state.sort, label: t("sort"), options: SORTS.map((value) => ({ value, label: t(`sort.${value}`) })), onChange: (event) => show({ sort: event.value }),
                })] : []),
            ]),
            rows.length === 0 ? ui.row({ w: "full", py: 80, center: true }, [words(t("nothing"), 14, { color: "text-weak" })]) : ui.col({ w: "full", gap: 1 }, rows),
            ...(items.length < total && items.length < MOST
                ? [ui.row({ w: "full", center: true, py: 8 }, [ui.button({ text: t("further"), variant: "outline", loading: found.status === "loading", onPress: () => show({ shown: state.shown + PAGE, open: state.open }) })])]
                : []),
        ]);
    }

    function detail(asked, width) {
        const found = read("/item", asked);
        const back = ui.row({ w: "full" }, [ui.button({ key: "back", text: t("back"), icon: "arrow-left", variant: "ghost-muted", size: "small", onPress: model.back })]);
        const item = found.json;
        if (item == null || item.name == null) {
            return ui.col({ w: "full", gap: 16 }, [back, waiting(found, model.refresh)]);
        }
        const fact = (value, label, icon) => ui.col({ gap: 2, pr: 28 }, [
            ui.row({ gap: 4, align: "center" }, [...(icon == null ? [] : [icon]), words(value, 15, { weight: "semibold", noWrap: true, tabular: true })]),
            quiet(label, { noWrap: true }),
        ]);
        const size = (item.files || []).reduce((sum, [, bytes]) => sum + bytes, 0);
        const facts = [
            ...(item.stars ? [fact(I18n.Number(item.stars), t("fact.stars"), ui.icon("library:star", { size: 13, color: GOLD }))] : []),
            ...(item.installs ? [fact(compact(item.installs), t("fact.installs"))] : []),
            ...(item.updated ? [fact(I18n.Date(Date.parse(item.updated), "monthDayYear"), t("fact.updated"))] : []),
            ...(item.repository ? [fact(item.license || t("fact.unknown"), t("fact.license"))] : []),
            ...(size > 0 ? [fact(t("fact.size", { count: I18n.Number(size / 1024, { maxFraction: 1 }) }), t("fact.files", { count: item.files.length }))] : []),
        ];
        const check = (icon, title, about, danger) => ui.row({ w: "full", gap: 11, align: "start" }, [
            ui.icon(icon, { size: 17, color: danger ? "status-warning" : "accent", shrink: false }),
            ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [words(title, 13, { weight: "semibold", wrap: true }), quiet(about, { wrap: true, selectable: true })]),
        ]);
        const server = item.server;
        const plugin = item.plugin;
        const tools = plugin == null ? [] : Object.keys(plugin.servers);
        const checks = plugin != null
            ? [
                item.scripts > 0
                    ? check("library:security", t("check.scripts", { count: item.scripts }), t("check.scripts.about"), true)
                    : check("library:security", t("check.noScripts"), t("check.noScripts.about")),
                ...(plugin.needs.length > 0 ? [check("library:key", t("check.key"), t("check.key.about", { names: I18n.List(plugin.needs.map((need) => need.name)) }))] : []),
                ...tools.filter((name) => plugin.servers[name].command != null).map((name) => check("console", t("check.starts", { name }), [plugin.servers[name].command, ...(plugin.servers[name].args || [])].join(" "), true)),
                ...(plugin.parts.hooks ? [check("circle-ban-sign", t("check.hooks"), t("check.hooks.about"), true)] : []),
                check("library:pinned", t("check.version"), t("check.version.about")),
            ]
            : server == null
            ? [
                check("library:read", t("check.read"), t("check.read.about")),
                item.scripts > 0
                    ? check("library:security", t("check.scripts", { count: item.scripts }), t("check.scripts.about"), true)
                    : check("library:security", t("check.noScripts"), t("check.noScripts.about")),
                check("library:pinned", t("check.version"), t("check.version.about")),
            ]
            : [
                server.needs != null && server.needs.length > 0
                    ? check("library:key", t("check.key"), t("check.key.about", { names: I18n.List(server.needs.map((need) => need.about || need.name)) }))
                    : item.local
                        ? check("console", t("check.local"), t("check.local.about"), true)
                        : check("library:key", t("check.account"), t("check.account.about")),
                check(item.local ? "code" : "globe", item.local ? t("check.command") : t("check.address"), item.local ? server.command.join(" ") : server.url),
                check("library:security", t("check.asks"), t("check.asks.about")),
            ];
        const across = width >= 760;
        const text = item.text == null ? "" : item.text.replace(/^---\n[\s\S]*?\n---\n*/, "");
        const inside = plugin == null ? [] : [["skills", plugin.parts.skills], ["commands", plugin.parts.commands.map((name) => `/${item.id}:${name.replaceAll("/", ":")}`)], ["agents", plugin.parts.agents], ["servers", tools]]
            .filter(([, names]) => names.length > 0)
            .map(([kind, names]) => ui.col({ w: "full", gap: 7 }, [
                quiet(t(`inside.${kind}`, { count: names.length }), { weight: "semibold" }),
                ui.row({ w: "full", gap: 6, wrap: true }, names.slice(0, 40).map((name) => ui.badge({ text: name, variant: "subtle" }))),
            ]));
        const main = ui.col({ grow: 1, shrink: true, minW: 0, w: across ? "62%" : "full", gap: 14 }, [
            words(t("does"), 16, { weight: "bold", role: "heading" }),
            words(item.about || t("does.unknown"), 13, { wrap: true, color: "text-base", selectable: true }),
            ...(inside.length === 0 ? [] : [words(t("inside"), 16, { weight: "bold", role: "heading", mt: 10 }), ...inside]),
            ...(text === "" ? [] : [
                words(t("reads"), 16, { weight: "bold", role: "heading", mt: 10 }),
                ui.col({ w: "full", maxH: 460, scrollY: true, pad: 18, radius: 14, fill: "surface-1", border: "border-weak" }, [ui.markdown({ source: text, size: "small" })]),
            ]),
            ...(item.siblings.length === 0 ? [] : [
                words(t("same"), 16, { weight: "bold", role: "heading", mt: 10 }),
                ui.col({ w: "full" }, item.siblings.map((own) => row(own, { size: 34 }))),
            ]),
        ]);
        const side = ui.col({ w: across ? "38%" : "full", shrink: true, minW: 0, gap: 16 }, [
            words(t("before"), 16, { weight: "bold", role: "heading" }),
            ...checks,
            ...(item.repository == null ? [] : [ui.row({}, [ui.button({ text: item.repository, icon: "github", variant: "outline", onPress: () => model.System.OpenExternal(`https://github.com/${item.repository}`) })])]),
        ]);
        return ui.col({ w: "full", gap: 24 }, [
            back,
            ui.row({ w: "full", gap: 20, align: "center" }, [
                picture(item, 92),
                ui.col({ grow: 1, shrink: true, minW: 0, gap: 4 }, [
                    ui.row({ gap: 7, align: "center", minW: 0 }, [words(item.name, 26, { weight: "bold", role: "heading", ...line }), ...seal(item, 18)]),
                    words(`${item.publisher || ""}${item.publisher ? " · " : ""}${t(`category.${item.category}`)}`, 13, { color: "text-weak", ...line }),
                    ...(item.blocked ? [ui.row({ gap: 5, align: "center" }, [ui.icon("lock", { size: 13, color: "status-warning" }), quiet(t("why.blocked"), { wrap: true, shrink: true })])] : []),
                ]),
                get(item, true),
            ]),
            ui.row({ w: "full", py: 14, wrap: true, gap: 12 }, facts),
            ui[across ? "row" : "col"]({ w: "full", gap: 34, align: "start" }, across ? [main, side] : [side, main]),
        ]);
    }

    const status = (row) => {
        if (row.blocked) {
            return ["warning", "status.blocked"];
        }
        const own = row.live == null ? null : row.live.status.status;
        if (!row.on || own == null) {
            return null;
        }
        const known = { connected: ["success", "status.connected"], needs_auth: ["warning", "status.account"], failed: ["danger", "status.failed"], pending: ["subtle", "status.pending"] };
        return known[own] || null;
    };

    function mine() {
        const found = read("/installed");
        if (found.json == null || found.json.skills == null) {
            return waiting(found, model.refresh);
        }
        const line1 = (kind, row) => {
            const item = row.item || { name: row.name || row.key, icon: null, kind };
            const fixed = row.scope == null;
            const origin = row.origin === "plugin" ? row.plugin : row.scope == null ? t(`origin.${row.origin}`) : t(row.scope === "all" ? "scope.all" : "scope.project");
            const told = status(row);
            const busy = state.busy.has(row.key);
            const held = row.parts == null ? [] : [["skills", row.parts.skills.length], ["commands", row.parts.commands.length], ["agents", row.parts.agents.length], ["servers", row.servers.length]];
            const parts = held.filter(([, count]) => count > 0).map(([part, count]) => t(`inside.${part}`, { count }));
            const about = parts.length > 0 ? parts.join(" · ") : row.live != null && row.live.status.error ? row.live.status.error : row.description || row.url || row.command || (row.item && row.item.about) || "";
            return ui.row(
                { key: `mine-${kind}-${row.scope || "fixed"}-${row.key}`, w: "full", gap: 12, px: 14, py: 11, align: "center", minW: 0 },
                [
                    picture(item, 36),
                    ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [
                        ui.row({ gap: 7, align: "center", minW: 0 }, [
                            words(item.name, 13, { weight: "semibold", ...line }),
                            ui.badge({ text: origin, variant: "subtle" }),
                            ...(told == null ? [] : [ui.badge({ text: t(told[1]), variant: told[0] })]),
                        ]),
                        quiet(about, line),
                    ]),
                    ...(row.live != null && row.on && row.live.status.status === "needs_auth" && row.live.integrationID != null
                        ? [ui.button({ text: t("signIn"), variant: "primary", shrink: false, onPress: () => model.signIn(row.live, item.name) })] : []),
                    ...(row.update ? [ui.button({ text: t("update"), variant: "primary", shrink: false, loading: busy || state.busy.has(row.item.id), onPress: () => task.spawn(model.update, row.item, row.scope) })] : []),
                    ...(fixed || row.origin === "own" && kind === "skill" ? [] : [ui.button({ text: t("remove"), label: `${t("remove")} ${item.name}`, variant: "ghost-muted", shrink: false, disabled: busy, onPress: () => task.spawn(model.remove, kind, row, item.name) })]),
                    ...(fixed ? [] : [ui.switch({ checked: row.on, disabled: busy, label: item.name, onChange: (event) => task.spawn(model.turn, kind, row, event.checked) })]),
                ],
            );
        };
        const group = (kind, title, rows) => {
            // Those that can change come first, then those of the app and of other programs.
            const sorted = [...rows.filter((own) => own.scope != null), ...rows.filter((own) => own.scope == null)];
            const lines = sorted.flatMap((own, at) => (at === 0 ? [] : [ui.divider({ mx: 14 })]).concat([line1(kind, own)]));
            return ui.col({ w: "full", gap: 10 }, [
                heading(title, I18n.Number(rows.length)),
                rows.length === 0 ? quiet(t(state.text === "" ? `none.${kind}` : "nothing")) : ui.col({ w: "full", radius: 14, fill: "surface-1", border: "border-weak", clip: 14 }, lines),
            ]);
        };
        const wanted = state.text.toLowerCase();
        const kept = (rows) => rows.filter((own) => `${own.key} ${own.name || ""} ${own.item ? own.item.name : ""}`.toLowerCase().includes(wanted));
        return ui.col({ w: "full", gap: 28 }, [
            ui.row({ w: "full", align: "center" }, [quiet(t("mine.about"), { ...line, grow: 1 }), ui.button({ key: "own", text: t("own"), icon: "plus", variant: "outline", shrink: false, onPress: model.add })]),
            group("mcp", "MCP", kept(found.json.servers)),
            group("skill", "Skills", kept(found.json.skills)),
            group("plugin", "Plugins", kept(found.json.plugins)),
        ]);
    }

    function scopes() {
        const own = model.folder();
        const options = [["all", t("scope.all")], ...(own == null ? [] : [["project", t("scope.only", { project: own.split("/").pop() })]])];
        return ui.row({ w: "full", gap: 8, role: "radiogroup", label: t("scope") }, options.map(([value, label]) =>
            ui.row(
                {
                    key: `scope-${value}`, h: 36, grow: 1, w: "50%", minW: 0, px: 10, center: true, radius: 9, focusable: true, role: "radio", label, selected: state.scope === value,
                    border: state.scope === value ? "accent" : "border-base", hover: "surface-hover",
                    onPress: () => {
                        state.scope = value;
                        drawn.Fire();
                    },
                },
                [words(label, 13, { weight: "medium", ...line })],
            )));
    }

    const buttons = (label, run) => ui.row({ w: "full", gap: 8, justify: "end", pt: 6 }, [
        ui.button({ text: t("cancel"), variant: "neutral", onPress: model.close }),
        ui.button({ text: label, variant: "primary", onPress: run }),
    ]);

    return {
        header() {
            drawn.Version();
            const tabs = [["home", t("discover")], ["skill", "Skills"], ["mcp", "MCP"], ["plugin", "Plugins"], ["mine", t("mine")]];
            const asked = { home: "search", mine: "search.mine" }[state.tab] || `search.${state.tab}`;
            return ui.row({ w: "full", gap: 16, align: "center" }, [
                ui.tabs({
                    items: tabs.map(([id, label]) => ({ id, label })),
                    value: state.tab,
                    onChange: (event) => {
                        search.SetText("");
                        show({ tab: event.value, category: null, open: [], text: "" });
                    },
                }),
                ui.spacer(),
                ui.field({ key: "search", w: 300, shrink: true, editor: search, icon: "magnifying-glass", placeholder: t(asked), label: t(asked), clearable: search.Text() !== "" }),
            ]);
        },
        page(width) {
            drawn.Version();
            const open = state.open[state.open.length - 1];
            if (open != null) {
                return detail(open, width);
            }
            if (state.tab === "mine") {
                return mine();
            }
            if (state.tab === "home") {
                return state.text === "" ? home(width) : list(null, width);
            }
            return list(state.tab, width);
        },
        adding() {
            drawn.Version();
            if (state.asked == null) {
                return null;
            }
            const { item, needs } = state.asked;
            const bundle = item.plugin != null;
            const service = item.kind === "mcp";
            const account = service && !item.local && needs.length === 0;
            return ui.col({ w: "full", pad: 24, gap: 14, align: "center" }, [
                picture(item, 60),
                words(t(service ? "connect.title" : "add.name", { name: item.name }), 17, { weight: "bold", textAlign: "center", wrap: true }),
                quiet(bundle && needs.length > 0 ? t("connect.key") : service ? t(account ? "connect.account" : item.local ? "connect.local" : "connect.key") : t("add.by", { publisher: item.repository || item.publisher }), { textAlign: "center", wrap: true }),
                ...needs.map((need, at) => ui.col({ key: `need-${need.name}`, w: "full", gap: 5 }, [
                    quiet(need.about || need.name, { wrap: true, w: "full" }),
                    ui.field({ w: "full", editor: fields[at], secure: need.secret === true, label: need.about || need.name, placeholder: need.name, onSubmit: model.confirm }),
                ])),
                scopes(),
                buttons(t(service ? "connect" : "get"), model.confirm),
            ]);
        },
        owning() {
            drawn.Version();
            return ui.col({ w: "full", pad: 24, gap: 14 }, [
                words(t("own.title"), 17, { weight: "bold" }),
                scopes(),
                ui.col({ w: "full", gap: 8, pad: 14, radius: 12, border: "border-weak" }, [
                    words(t("own.server"), 13, { weight: "semibold" }),
                    ui.field({ w: "full", editor: name, label: t("own.name"), placeholder: t("own.name") }),
                    ui.field({ w: "full", editor: address, label: t("own.address"), placeholder: "https://", onSubmit: () => task.spawn(model.own) }),
                    ui.row({ w: "full", justify: "end" }, [ui.button({ text: t("connect"), variant: "primary", onPress: () => task.spawn(model.own) })]),
                ]),
                ui.row({ w: "full", gap: 10, pad: 14, radius: 12, border: "border-weak", align: "center" }, [
                    ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [words(t("own.skill"), 13, { weight: "semibold" }), quiet(t("own.skill.about"), { wrap: true })]),
                    ui.button({ text: t("own.pick"), variant: "outline", shrink: false, onPress: () => task.spawn(model.pick) }),
                ]),
                ui.row({ w: "full", justify: "end" }, [ui.button({ text: t("cancel"), variant: "neutral", onPress: model.close })]),
            ]);
        },
    };
};
