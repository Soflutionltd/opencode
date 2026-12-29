// The shapes the statistics are drawn with, those of the pages of MCP Hub: figures between two
// hairlines, wide bars and open tables, on the page itself.

const ui = require("@opencode/ui");

exports.create = (model, base) => {
    const { I18n } = model;
    const { t, words, quiet, line } = base;

    const rule = (props) => ui.box({ w: "full", h: 1, fill: "border-weak", ...props });

    // One of a few, in a track.
    const choice = (id, label, options, value, press) => ui.row(
        { key: `choice-${id}`, h: 34, pad: 3, gap: 2, radius: 10, fill: "surface-2", role: "group", label, shrink: false },
        options.map(([own, text]) => ui.row(
            {
                key: `choice-${id}-${own}`, h: 28, radius: 8, role: "radio", label: text, selected: own === value, focusable: true, shrink: false,
                ...(own === value ? {} : { hover: "surface-hover" }), onPress: () => press(own),
            },
            // The selected one is a sheet over the track, not the grey of a selected row.
            [ui.row({ h: 28, px: 13, align: "center", radius: 8, ...(own === value ? { fill: "bg-base", shadow: "raised" } : {}) }, [
                words(text, 13, { weight: own === value ? "semibold" : "medium", noWrap: true, color: own === value ? "text-strong" : "text-base" }),
            ])],
        )),
    );

    const title = (text, ends = []) => ui.row({ w: "full", minH: 34, gap: 10, align: "center" }, [
        words(text, 16, { weight: "semibold", role: "heading", shrink: false }), ui.spacer(), ...ends,
    ]);

    // Each is a name, a value and a word about it.
    const tiles = (rows) => ui.col({ w: "full" }, [
        rule(),
        ui.row({ w: "full", cols: 4, gap: 16, py: 15, wrap: true }, rows.map(([label, value, about, danger]) => ui.col({ key: `tile-${label}`, gap: 2, minW: 0 }, [
            quiet(label, line),
            words(value, 19, { weight: "semibold", tabular: true, noWrap: true, ...(danger ? { color: "status-danger" } : {}) }),
            ...(about === "" ? [] : [quiet(about, { wrap: true })]),
        ]))),
        rule(),
    ]);

    // Each bar says what it is under the pointer, and has parts from the bottom up.
    function bars(rows, first, last) {
        const high = 140;
        const sum = (row) => row.parts.reduce((all, part) => all + part.value, 0);
        const most = Math.max(...rows.map(sum)) || 1;
        return ui.col({ w: "full" }, [
            ui.row({ w: "full", h: high, gap: rows.length > 40 ? 2 : rows.length > 8 ? 4 : 12, align: "end" }, rows.map((row) => {
                const parts = row.parts.filter((part) => part.value > 0).map((part) => ({ ...part, h: Math.max(2, Math.round((part.value / most) * (high - 4))) }));
                return ui.col({ key: `bar-${row.key}`, grow: 1, w: `${100 / rows.length}%`, h: high, minW: 0, gap: 1, justify: "end", help: row.about, label: row.about }, parts.reverse().map((part, at) =>
                    ui.box({ w: "full", h: part.h, fill: part.color, corners: at === 0 ? [3, 3, 0, 0] : [0, 0, 0, 0] })));
            })),
            rule(),
            ui.row({ w: "full", pt: 6 }, [quiet(first), ui.spacer(), quiet(last)]),
        ]);
    }

    // The first column takes the room that is left. The others have a width.
    function table(columns, rows) {
        const cell = (content, at, head) => {
            const props = { tabular: true, noWrap: true, ...(head ? {} : { color: "text-strong" }) };
            const own = typeof content === "string" ? words(content, head ? 12 : 13, { ...(head ? { color: "text-weak" } : {}), ...props, ...line, ...(at === 0 && !head ? { weight: "medium" } : {}) }) : content;
            const column = columns[at];
            return column.w == null
                ? ui.row({ grow: 1, shrink: true, minW: 0, w: column.part || "50%" }, [own])
                : ui.row({ w: column.w, shrink: false, justify: "end", minW: 0 }, [own]);
        };
        return ui.col({ w: "full" }, [
            ui.row({ w: "full", h: 32, gap: 10, align: "center" }, columns.map((column, at) => cell(column.name, at, true))),
            rule({ fill: "border-base" }),
            ...rows.flatMap((row) => [
                ui.row({ key: `line-${row.key}`, w: "full", h: 38, gap: 10, align: "center", minW: 0, ...(row.press == null ? {} : { role: "button", label: row.label, focusable: true, hover: "surface-hover", onPress: row.press }) }, row.cells.map((content, at) => cell(content, at, false))),
                rule(),
            ]),
        ]);
    }

    // How full something is, with a mark where an even use would be.
    const meter = (part, color, mark) => ui.box({ w: "full", h: 6, radius: 3, fill: "surface-3" }, [
        ui.box({ w: `${Math.min(100, Math.max(part > 0 ? 1 : 0, part))}%`, h: 6, radius: 3, fill: color }),
        ...(mark == null ? [] : [ui.row({ pin: { left: 0, top: -3 }, w: "full", h: 12 }, [ui.box({ w: `${Math.min(99.5, mark)}%`, h: 12 }), ui.box({ w: 2, h: 12, fill: "text-strong", shrink: false })])]),
    ]);

    const COLORS = { Anthropic: "#c96f4a", OpenAI: "#5b6475" };
    const OTHERS = ["#3f7fd1", "#3d9a6a", "#a56cc1", "#c99a2e"];
    const ink = (maker, at = 0) => COLORS[maker] || OTHERS[at % OTHERS.length];
    const color = (maker, at) => ui.hex(ink(maker, at));
    const wash = (maker, at) => ui.hex(`${ink(maker, at)}26`);
    const percent = (value, digits = 0) => I18n.Number(value / 100, { style: "percent", maxFraction: digits });
    function short(value) {
        const [unit, size] = value >= 1e9 ? ["billion", 1e9] : value >= 1e6 ? ["million", 1e6] : value >= 1e3 ? ["thousand", 1e3] : ["one", 1];
        const count = I18n.Number(value / size, { maxFraction: size === 1 || value / size >= 100 ? 0 : 1 });
        return size === 1 ? count : t(`short.${unit}`, { count });
    }
    // Large amounts need no cents.
    function money(value, currency = "USD") {
        const whole = value >= 100 || value % 1 === 0;
        // Cents have two digits, after the sign the language uses.
        const amount = whole ? I18n.Number(value, { maxFraction: 0 }) : value.toFixed(2).replace(".", I18n.Number(0.5).slice(1, 2));
        return I18n.Has(`money.${currency}`) ? t(`money.${currency}`, { amount }) : I18n.Number(value, { style: "currency", currency, localePattern: true });
    }
    const legend = (makers) => makers.map((maker, at) => ui.row({ key: `legend-${maker}`, gap: 5, align: "center", shrink: false }, [ui.box({ w: 9, h: 9, radius: 3, fill: color(maker, at) }), quiet(maker, { noWrap: true })]));

    return { rule, choice, title, tiles, bars, table, meter, color, wash, percent, short, money, legend };
};
