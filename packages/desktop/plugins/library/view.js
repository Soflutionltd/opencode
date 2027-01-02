// What the library shows. Everything comes from the service a page at a time, and pictures load as
// they are drawn.

const ui = require("@opencode/ui");

const CATEGORIES = ["design", "development", "testing", "security", "data", "cloud", "writing"];
const THEMES = ["development", "design", "data", "cloud", "testing", "security", "writing", "sales", "team", "automation", "ai"];
// What the catalog can really rank for each kind.
const SORTS = { skill: ["rising", "stars", "installs", "recent"], mcp: ["stars", "recent"], plugin: ["stars", "recent"] };
// See-through, so they suit a dark window too.
const TINTS = { blue: ui.hex("#2f6bea1f"), orange: ui.hex("#e8862e26") };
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
                    search.SetText("");
                    show({ tab: item.kind, open: [], text: "" });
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
            return ui.col({ key: "offline", w: "full", py: 80, gap: 10, align: "center" }, [
                words(t("offline"), 15, { weight: "semibold" }),
                quiet(t("offline.about")),
                ui.button({ text: t("retry"), variant: "outline", onPress: retry }),
            ]);
        }
        return ui.row({ key: "waiting", w: "full", py: 100, center: true }, [ui.loader({ label: t("loading") })]);
    }

    const three = (width) => (width >= 900 ? 3 : width >= 600 ? 2 : 1);

    // Its stars and who publishes it, on the line under its name.
    const short = (item) => ui.row({ gap: 6, align: "center", minW: 0 }, [
        ...stars(item),
        quiet(item.kind === "skill" && item.installs > 0 && state.sort === "installs" ? t("installs", { count: compact(item.installs) }) : item.about, line),
    ]);

    const fan = (items) => ui.row({ w: 136, cols: 2, gap: 12, wrap: true, shrink: false }, items.slice(0, 4).map((item) => picture(item, 62)));

    function hero(key, tint, ink, over, title, about, action, side) {
        return ui.row({ key: `hero-${key}`, w: "50%", grow: 1, shrink: true, minW: 0, h: 208, px: 24, py: 22, gap: 16, radius: 16, fill: tint, align: "center" }, [
            ui.col({ grow: 1, shrink: true, minW: 0, h: "full", gap: 4 }, [
                words(over, 13, { weight: "semibold", color: ink, ...line }),
                words(title, 21, { weight: "bold", role: "heading", wrap: true, maxLines: 2 }),
                words(about, 13, { wrap: true, color: "text-base", maxLines: 3 }),
                ui.spacer(),
                ui.row({}, [action]),
            ]),
            side,
        ]);
    }

    function home(width) {
        const found = read("");
        if (found.json == null || found.json.skills == null) {
            return waiting(found, model.refresh);
        }
        const { made, topics, picks, rising, skills, servers, folders, featured } = found.json;
        if (state.group) {
            const back = ui.row({ w: "full" }, [ui.button({ key: "back", text: t("back"), icon: "arrow-left", variant: "ghost-muted", size: "small", onPress: () => show({ group: false }) })]);
            return ui.col({ w: "full", gap: 16 }, [
                back,
                words(t(`group.${featured.theme}`), 24, { weight: "bold", role: "heading", wrap: true }),
                words(t(`group.${featured.theme}.about`), 14, { color: "text-base", wrap: true }),
                ui.col({ w: "full", gap: 1 }, featured.items.map((item) => row(item))),
            ]);
        }
        const project = (model.folder() || "").split("/").pop();
        const beside = width >= 760;
        // One the user can read the description of.
        const readable = (item) => !/[\u3000-\u9fff\uac00-\ud7af]/.test(item.about);
        const star = rising.find((item) => item.installed == null && readable(item)) || rising[0];
        const heroes = [
            ...(featured.items.length < 2 ? [] : [hero("group", TINTS.blue, "text-interactive", t("group"), t(`group.${featured.theme}`), t(`group.${featured.theme}.about`),
                ui.button({ text: t("group.open"), variant: "contrast", onPress: () => show({ group: true }) }), fan(featured.items))]),
            ...(star == null ? [] : [hero("skill", TINTS.orange, "status-warning", t("moment"), star.name, star.about, get(star, false), picture(star, 104))]),
        ];
        const ranked = (item, at) => row(item, { rank: at + 1, about: short(item) });
        // A catalog that was not made again lately says of when it is.
        const old = Date.now() - made * 1000 > 9 * 24 * 60 * 60 * 1000;
        const climbing = (item, at) => row(item, {
            rank: at + 1,
            about: ui.row({ gap: 6, align: "center", minW: 0 }, [quiet(t("growth", { count: I18n.Number(item.growth) }), { color: "status-success", weight: "semibold", noWrap: true, shrink: false }), quiet(item.about, line)]),
        });
        const all = (change) => () => show({ category: null, sort: "stars", group: false, ...change });
        return ui.col({ w: "full", gap: 30 }, [
            ...(heroes.length === 0 ? [] : [ui[beside ? "row" : "col"]({ w: "full", gap: 16 }, heroes)]),
            ...(picks.length === 0 ? [] : [ui.col({ w: "full", gap: 8 }, [heading(t("picked.of", { project }), t("picked.about", { topics: I18n.List(topics.slice(0, 4)) })), grid(picks.slice(0, 6), three(width), (item) => row(item, { about: t("picked.for", { topic: item.topic, about: item.about }) }))])]),
            ...(rising.length === 0 ? [] : [ui.col({ w: "full", gap: 8 }, [
                heading(t("rising"), old ? t("asof", { date: I18n.Date(made * 1000, "monthDayYear") }) : t("weeks"), all({ tab: "skill", sort: "rising" })),
                grid(rising, three(width), climbing),
            ])]),
            ui.col({ w: "full", gap: 8 }, [heading(t("best"), t("best.about"), all({ tab: "skill" })), grid(skills.slice(0, 6), three(width), ranked)]),
            ui.col({ w: "full", gap: 8 }, [heading(t("tools"), t("tools.about"), all({ tab: "mcp" })), grid(servers.slice(0, 6), three(width), (item) => row(item, { about: short(item) }))]),
            ui.col({ w: "full", gap: 8 }, [
                heading(t("needs")),
                own.shelf(width, folders.map((folder) => ({ id: folder.id, title: t(`category.${folder.id}`), count: folder.count, icons: folder.icons, alarm: 0, press: all({ tab: "mcp", category: folder.id }) }))),
            ]),
        ]);
    }

    function list(kind, width) {
        const sorts = SORTS[kind] || SORTS.mcp;
        const sort = sorts.includes(state.sort) ? state.sort : "stars";
        const found = read("/items", { kind, category: state.category, sort, text: state.text, limit: Math.min(state.shown, MOST) });
        const items = found.json == null ? null : found.json.items;
        const chosen = ui.row({ w: "full", gap: 7, align: "center", wrap: true }, [
            ...sorts.map((id) => ui.row(
                { key: `sort-${id}`, h: 28, px: 12, align: "center", radius: 14, role: "button", label: t(`sort.${id}`), focusable: true, shrink: false, fill: sort === id ? "surface-inverse" : "surface-1", border: sort === id ? "surface-inverse" : "border-weak", ...(sort === id ? {} : { hover: "surface-hover" }), onPress: () => show({ sort: id }) },
                [words(t(`sort.${id}`), 12, { weight: "medium", noWrap: true, color: sort === id ? "bg-base" : "text-base" })],
            )),
            ui.spacer(),
            ui.select({
                value: state.category || "all", label: t("categories"),
                options: [{ value: "all", label: t("categories.all") }, ...CATEGORIES.map((id) => ({ value: id, label: t(`category.${id}`) }))],
                onChange: (event) => show({ category: event.value === "all" ? null : event.value }),
            }),
        ]);
        if (items == null) {
            return ui.col({ w: "full", gap: 14 }, [chosen, waiting(found, model.refresh)]);
        }
        const total = found.json.total;
        return ui.col({ w: "full", gap: 10 }, [
            chosen,
            quiet(t(state.text === "" ? "total" : "results", { count: I18n.Number(total) }), { pl: 8 }),
            items.length === 0 ? ui.row({ w: "full", py: 60, center: true }, [words(t("nothing"), 14, { color: "text-weak" })]) : grid(items, three(width), (item) => row(item, { about: short(item) })),
            ...(items.length < total && items.length < MOST
                ? [ui.row({ w: "full", center: true, py: 8 }, [ui.button({ text: t("further"), variant: "outline", loading: found.status === "loading", onPress: () => show({ shown: state.shown + PAGE }) })])]
                : []),
        ]);
    }

    // The user's own first, then the store.
    function shop(kind, width) {
        const mine = own.block(kind, width);
        return ui.col({ w: "full", gap: 30 }, [
            ...(mine == null ? [] : [mine]),
            ui.col({ w: "full", gap: 12 }, [heading(t("store")), field(kind, { w: "full" }), list(kind, width)]),
        ]);
    }

    const field = (asked, props) => ui.field({ key: "search", editor: search, icon: "magnifying-glass", placeholder: t(asked === "home" ? "search" : `search.${asked}`), label: t(asked === "home" ? "search" : `search.${asked}`), clearable: search.Text() !== "", ...props });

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

    const base = { t, words, quiet, line, picture, heading, waiting, themes: THEMES };
    const own = require("./mine.js").create(model, base);
    const skill = require("./skill.js").create(model, { ...base, trouble: own.trouble });
    const look = require("./look.js").create(model, base);
    const figures = require("./figures.js").create(model, base, look);
    const pages = {
        limits: require("./limits.js").create(model, base, look).page,
        spent: require("./spent.js").create(model, base, look).page,
        calls: () => figures.page(700),
    };
    // What a search of the settings last opened.
    let seen = null;

    function scopes() {
        const place = model.folder();
        const options = [["all", t("scope.all")], ...(place == null ? [] : [["project", t("scope.only", { project: place.split("/").pop() })]])];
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
            const tabs = [["home", t("discover")], ["mcp", "MCP"], ["skill", "Skills"], ["plugin", "Plugins"]];
            return ui.row({ w: "full", gap: 16, align: "center" }, [
                ui.tabs({
                    items: tabs.map(([id, label]) => ({ id, label })),
                    value: state.tab,
                    onChange: (event) => {
                        search.SetText("");
                        show({ tab: event.value, category: null, folder: null, group: false, sort: "stars", open: [], text: "" });
                    },
                }),
                ui.spacer(),
                ...(state.tab === "home" ? [field("home", { w: 280, shrink: true })] : []),
            ]);
        },
        page(width) {
            drawn.Version();
            const open = state.open[state.open.length - 1];
            const shown = () => {
                if (open != null && open.own != null) {
                    return skill.page(open.own, width);
                }
                if (open != null) {
                    return detail(open, width);
                }
                if (state.tab === "home") {
                    return state.text === "" ? home(width) : list(null, width);
                }
                return shop(state.tab, width);
            };
            // Each page has its own rows: none takes the place of a row of another one.
            return ui.col({ w: "full" }, [ui.col({ key: `page-${open == null ? state.tab : "one"}`, w: "full" }, [shown()])]);
        },
        // Beside the menu of the settings: narrower than the page of the extensions.
        statistics(target) {
            drawn.Version();
            if (target != null && target !== seen && pages[target] != null) {
                state.stats = target;
            }
            seen = target;
            return ui.col({ w: "full", gap: 18 }, [
                ui.row({ w: "full" }, [look.choice("stats", t("figures"), [["limits", t("limits")], ["spent", t("spent")], ["calls", t("statistics.calls")]], state.stats, (id) => show({ stats: id }))]),
                ui.col({ key: `stats-${state.stats}`, w: "full" }, [pages[state.stats]()]),
            ]);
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
