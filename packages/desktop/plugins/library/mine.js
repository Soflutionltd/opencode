// The user's own extensions, at the top of the tab of each kind: folders, then what is in the open one.

const ui = require("@opencode/ui");

const FEW = 5;
const LISTS = { mcp: "servers", skill: "skills", plugin: "plugins" };
const PAPER = { back: ui.hex("#4d9fe0"), top: ui.hex("#8fcbf6"), bottom: ui.hex("#5fadea"), tile: ui.hex("#ffffff"), line: ui.hex("#d9dee6") };

exports.create = (model, base) => {
    const { I18n, state, read, show } = model;
    const { t, words, quiet, line, picture, heading, waiting } = base;

    // A folder with the pictures of what is in it.
    function drawing(icons) {
        const tile = (own, at) => ui.box({ pin: { left: 17 + at * 25, top: at === 1 ? 3 : 7 }, w: 29, h: 29, radius: 7, center: true, fill: PAPER.tile, border: PAPER.line }, [
            typeof own === "string" ? ui.image({ src: own, w: 19, h: 19, radius: 4, fit: "cover" }) : words(own.letter, 12, { weight: "semibold", color: ui.hex("#55555c") }),
        ]);
        return ui.box({ w: 108, h: 84, shrink: false }, [
            ui.box({ pin: { left: 3, top: 12 }, w: 44, h: 20, corners: [8, 8, 0, 0], fill: PAPER.back }),
            ui.box({ pin: { left: 3, top: 20 }, w: 102, h: 60, radius: 8, fill: PAPER.back }),
            ...icons.slice(0, 3).map(tile),
            ui.box({ pin: { left: 0, top: 30 }, w: 108, h: 52, radius: 9, gradient: [PAPER.top, PAPER.bottom], angle: 180 }),
        ]);
    }

    function folder({ id, title, count, icons, alarm, on, press }) {
        return ui.col(
            {
                key: `folder-${id}`, align: "center", gap: 3, pt: 10, pb: 10, px: 4, radius: 12, minW: 0, role: "button", label: `${title}, ${count}`, focusable: true,
                selected: on === true, ...(on ? { fill: "accent-subtle" } : {}), hover: "surface-hover", onPress: press,
            },
            [
                drawing(icons),
                words(title, 13, { weight: "semibold", mt: 5, ...line }),
                ui.row({ gap: 4, align: "center", minW: 0 }, [
                    quiet(I18n.Number(count), { tabular: true, noWrap: true }),
                    ...(alarm > 0 ? [quiet(`· ${t("mine.check", { count: alarm })}`, { color: "status-danger", noWrap: true })] : []),
                ]),
            ],
        );
    }

    const shelf = (width, folders) => ui.row({ w: "full", cols: width >= 900 ? 6 : width >= 600 ? 4 : 3, gap: 8, wrap: true }, folders.map(folder));

    const title = (row) => (row.item != null ? row.item.name : row.name || row.key);
    const letter = (row) => ({ letter: title(row).slice(0, 1).toUpperCase() });
    const nameOf = (made, id) => {
        const own = made.find((known) => known.id === id);
        return own == null ? t(`folder.${id}`) : own.name;
    };

    // What is wrong with one, and what to do about it. Nothing when it works.
    function trouble(row, figures) {
        const live = row.live == null || !row.on ? null : row.live.status.status;
        if (row.on && live === "needs_auth") {
            return { text: t("status.account"), sign: row.live.integrationID != null };
        }
        if (live === "failed") {
            return { text: t("status.failed") };
        }
        const own = row.on ? figures.get(row.key) : null;
        return own != null && own.broken ? { text: t(`reason.${own.reasons[0].kind}`), look: true } : null;
    }

    function told(row, wrong, own) {
        if (row.blocked) {
            return quiet(t("status.blocked"), { color: "status-warning", ...line });
        }
        if (wrong != null) {
            const press = wrong.look ? { role: "button", focusable: true, cursor: "pointer", onPress: () => model.failures(row.key) } : {};
            return ui.row({ minW: 0, label: wrong.text, ...press }, [quiet(wrong.text, { color: "status-danger", ...line })]);
        }
        const works = row.live != null ? row.live.status.status === "connected" : own != null && own.calls > 0;
        return quiet(t(!row.on ? "status.off" : works ? "status.connected" : "status.on"), { ...(row.on && works ? { color: "status-success" } : {}), ...line });
    }

    function one(kind, row, figures, made, width) {
        const item = row.item || { name: title(row), icon: null, kind };
        const own = figures.get(row.key);
        const wrong = trouble(row, figures);
        const busy = state.busy.has(row.key);
        // What another program manages, or the app itself, can only be looked at here.
        const fixed = row.scope == null;
        const held = row.parts == null ? [] : [["skills", row.parts.skills.length], ["commands", row.parts.commands.length], ["agents", row.parts.agents.length], ["servers", row.servers.length]];
        const parts = held.filter(([, count]) => count > 0).map(([part, count]) => t(`inside.${part}`, { count }));
        const failed = row.live != null && row.live.status.error;
        const about = parts.length > 0 ? parts.join(" · ") : failed || row.description || (row.item && row.item.about) || row.url || row.command || "";
        const origin = row.origin === "plugin" ? row.plugin : row.origin === "hub" ? null : fixed ? t(`origin.${row.origin}`) : row.scope === "project" ? t("scope.project") : null;
        const wide = width >= 760;
        const move = async () => {
            const options = [...made.map((known) => ({ value: known.id, label: known.name })), ...base.themes.map((id) => ({ value: id, label: t(`folder.${id}`) }))];
            await model.move(kind, row, options);
        };
        return ui.row({ key: `mine-${kind}-${row.scope || row.origin}-${row.key}`, w: "full", gap: 12, px: 14, py: 10, align: "center", minW: 0, hoverGroup: true }, [
            picture(item, 34),
            ui.col({ grow: 1, shrink: true, minW: 0, gap: 2, ...(kind === "skill" ? { key: "look", role: "button", label: title(row), focusable: true, cursor: "pointer", onPress: () => model.look(row) } : {}) }, [
                ui.row({ gap: 7, align: "center", minW: 0 }, [
                    words(title(row), 13, { weight: "semibold", ...line }),
                    ...(origin == null ? [] : [ui.badge({ text: origin, variant: "subtle" })]),
                ]),
                ...(about === "" ? [] : [quiet(about, line)]),
            ]),
            ...(wide ? [ui.row({ w: 128, shrink: false }, [quiet(own == null || own.calls === 0 ? "" : t(kind === "skill" ? "calls.skill" : "calls", { count: own.calls < 1000 ? own.calls : I18n.Number(own.calls) }), { tabular: true, ...line })])] : []),
            ui.row({ w: wide ? 190 : 110, shrink: false, minW: 0 }, [told(row, wrong, own)]),
            ...(wrong != null && wrong.sign ? [ui.button({ text: t("signIn"), variant: "primary", shrink: false, onPress: () => model.signIn(row.live, title(row)) })] : []),
            ...(row.update ? [ui.button({ text: t("update"), variant: "primary", shrink: false, loading: busy || state.busy.has(row.item.id), onPress: () => task.spawn(model.update, row.item, row.scope) })] : []),
            ui.iconButton({ icon: "folder", variant: "ghost-muted", size: "small", label: t("move.label", { name: title(row) }), help: t("move"), shrink: false, onPress: () => task.spawn(move) }),
            ...(fixed || (row.origin === "own" && kind === "skill") ? [] : [ui.iconButton({ icon: "trash", variant: "ghost-muted", size: "small", label: `${t("remove")} ${title(row)}`, help: t("remove"), shrink: false, disabled: busy, onPress: () => task.spawn(model.remove, kind, row, title(row)) })]),
            ...(fixed ? [] : [ui.switch({ checked: row.on, disabled: busy, label: title(row), onChange: (event) => task.spawn(model.turn, kind, row, event.checked) })]),
        ]);
    }

    function block(kind, width) {
        const found = read("/installed");
        if (found.json == null || found.json.skills == null) {
            return waiting(found, model.refresh);
        }
        const counted = read("/figures", { days: 30 });
        const known = counted.json == null || counted.json.extensions == null ? [] : counted.json.extensions;
        const figures = new Map(known.filter((own) => own.kind === kind).map((own) => [own.key, own]));
        const made = found.json.folders;
        // A gateway that works is its servers. One that does not has to be seen.
        const all = found.json[LISTS[kind]]
            .filter((row) => row.gateway !== true || row.live == null || row.live.status.status !== "connected")
            .map((row) => (row.gateway === true ? { ...row, name: t("gateway") } : row));
        const wrong = (row) => trouble(row, figures) != null;
        // Those that need something come first, then those that can change here, and the ones that are off last.
        const order = (row) => (wrong(row) ? 0 : !row.on || row.blocked ? 3 : row.scope != null ? 1 : 2);
        const rows = [...all].sort((a, b) => order(a) - order(b) || title(a).localeCompare(title(b)));
        const lines = (own) => ui.col({ w: "full", radius: 12, border: "border-weak", clip: 12 }, own.flatMap((row, at) => (at === 0 ? [] : [ui.divider({ mx: 14 })]).concat([one(kind, row, figures, made, width)])));
        const alarms = rows.filter(wrong).length;
        const about = rows.length === 0 ? null : [I18n.Number(rows.length), ...(alarms > 0 ? [t("mine.check", { count: alarms })] : [])].join(" · ");
        const top = ui.row({ w: "full", gap: 8, align: "center" }, [
            words(t(`mine.${kind}`), 16, { weight: "bold", role: "heading", shrink: false }),
            ...(about == null ? [] : [quiet(about, line)]),
            ui.spacer(),
            ui.button({ key: "make", text: t("folder.make"), variant: "ghost", size: "small", shrink: false, onPress: () => task.spawn(model.make) }),
            ...(kind === "plugin" ? [] : [ui.button({ key: "own", text: t("own"), icon: "plus", variant: "outline", size: "small", shrink: false, onPress: model.add })]),
        ]);
        if (state.text !== "") {
            const wanted = state.text.toLowerCase();
            const kept = rows.filter((row) => `${row.key} ${title(row)}`.toLowerCase().includes(wanted));
            return kept.length === 0 ? null : ui.col({ w: "full", gap: 10 }, [top, lines(kept.slice(0, 20))]);
        }
        if (rows.length === 0 && made.length === 0) {
            return ui.col({ w: "full", gap: 8 }, [top, quiet(t(`none.${kind}`))]);
        }
        if (rows.length <= FEW && made.length === 0) {
            return ui.col({ w: "full", gap: 12 }, [top, lines(rows)]);
        }
        const inside = new Map();
        for (const row of rows) {
            inside.set(row.folder, [...(inside.get(row.folder) || []), row]);
        }
        const ids = [...made.map((own) => own.id), ...[...inside.keys()].filter((id) => !made.some((own) => own.id === id))];
        const folders = ids.map((id) => {
            const own = inside.get(id) || [];
            const icons = own.filter((row) => row.item != null && row.item.icon != null).map((row) => row.item.icon);
            return {
                id: `${kind}-${id}`, title: nameOf(made, id), count: own.length, alarm: own.filter(wrong).length, on: state.folder === id,
                icons: [...new Set(icons), ...own.filter((row) => row.item == null || row.item.icon == null).map(letter)],
                press: () => show({ folder: state.folder === id ? null : id, shown: state.shown }),
            };
        });
        folders.sort((a, b) => b.count - a.count);
        const open = ids.includes(state.folder) ? state.folder : null;
        const custom = made.find((own) => own.id === open);
        return ui.col({ w: "full", gap: 14 }, [
            top,
            shelf(width, folders),
            ...(open == null ? [] : [ui.col({ w: "full", gap: 8 }, [
                ui.row({ w: "full", h: 28, gap: 6, align: "center" }, [
                    words(nameOf(made, open), 14, { weight: "semibold", ...line }),
                    ui.spacer(),
                    ...(custom == null ? [] : [
                        ui.button({ text: t("folder.rename"), variant: "ghost-muted", size: "small", onPress: () => task.spawn(model.rename, custom) }),
                        ui.button({ text: t("folder.remove"), variant: "ghost-muted", size: "small", onPress: () => task.spawn(model.discard, custom) }),
                    ]),
                ]),
                (inside.get(open) || []).length === 0 ? quiet(t("folder.empty")) : lines(inside.get(open)),
            ])]),
        ]);
    }

    return { block, shelf, heading, trouble };
};
