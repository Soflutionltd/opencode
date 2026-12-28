// How the user's extensions do: what is called, what fails, why, and what to do about it.

const ui = require("@opencode/ui");

const PERIODS = [30, 7, 1];
const FIRST = 8;

exports.create = (model, base) => {
    const { I18n, state, read, show } = model;
    const { t, words, quiet, line, picture, waiting } = base;
    const share = (own) => (own.calls === 0 ? 0 : own.failures / own.calls);
    const percent = (value) => t("figures.percent", { count: I18n.Number(value * 100, { maxFraction: 1 }) });
    const seconds = (value) => (value == null ? "–" : t("figures.seconds", { count: I18n.Number(value / 1000, { maxFraction: value < 9950 ? 1 : 0 }) }));
    const title = (own) => (own.item != null ? own.item.name : own.key);
    const face = (own, size) => picture(own.item || { name: own.key, icon: null }, size);
    const box = (children, props) => ui.col({ w: "full", minW: 0, pad: 18, gap: 10, radius: 12, border: "border-weak", ...props }, children);

    const chip = (id, label, on, press) => ui.row(
        { key: `chip-${id}`, h: 28, px: 12, align: "center", radius: 14, role: "button", label, focusable: true, shrink: false, fill: on ? "surface-inverse" : "surface-1", border: on ? "surface-inverse" : "border-weak", ...(on ? {} : { hover: "surface-hover" }), onPress: press },
        [words(label, 12, { weight: "medium", noWrap: true, color: on ? "bg-base" : "text-base" })],
    );

    // What failed, in the words of the extension.
    const reasons = (own) => ui.col({ w: "full", gap: 8, pl: 46, pb: 6 }, own.reasons.map((reason) => ui.col({ w: "full", gap: 1, minW: 0 }, [
        ui.row({ gap: 6, align: "center", minW: 0 }, [
            words(reason.tool === "" ? t(`reason.${reason.kind}`) : reason.tool, 12, { weight: "semibold", ...line }),
            quiet(`${t("figures.times", { count: reason.count })} · ${I18n.Date(reason.last, "monthDayYear")}`, { noWrap: true, shrink: false }),
        ]),
        ...(reason.text === "tool_error" ? [] : [quiet(reason.text, { wrap: true, selectable: true })]),
    ])));

    function repair(own, at) {
        const open = state.shownReasons === own.key;
        const reason = own.reasons[0];
        return ui.col({ key: `repair-${own.key}`, w: "full", gap: 8 }, [
            ...(at === 0 ? [] : [ui.divider({})]),
            ui.row({ w: "full", gap: 12, py: 4, align: "center", minW: 0 }, [
                face(own, 34),
                ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [
                    words(title(own), 13, { weight: "semibold", ...line }),
                    quiet(`${t(`reason.${reason.kind}.about`)} ${t("figures.failed", { count: own.failures })}`, { wrap: true }),
                ]),
                ui.button({ text: t(open ? "figures.hide" : "figures.look"), label: `${t(open ? "figures.hide" : "figures.look")} ${title(own)}`, variant: "outline", shrink: false, onPress: () => show({ shownReasons: open ? null : own.key }) }),
                ui.button({ text: t("figures.repair"), label: `${t("figures.repair")} ${title(own)}`, variant: "contrast", shrink: false, onPress: () => task.spawn(model.repair, own, title(own)) }),
            ]),
            ...(open ? [reasons(own)] : []),
        ]);
    }

    function bars(days) {
        const most = Math.max(1, ...days.map((day) => day.calls));
        const high = 150;
        const height = (count) => (count === 0 ? 0 : Math.max(2, Math.round((count / most) * high)));
        const date = (day) => I18n.Date(Date.parse(`${day}T12:00:00`), "monthDayYear");
        return ui.col({ w: "full", gap: 6 }, [
            ui.row({ w: "full", h: high + 2, gap: days.length > 7 ? 3 : 10, align: "end" }, days.map((day) => {
                const failed = height(day.failures);
                const about = `${date(day.day)} · ${t("calls", { count: I18n.Number(day.calls) })} · ${t("figures.failed", { count: I18n.Number(day.failures) })}`;
                return ui.col({ key: `day-${day.day}`, grow: 1, w: `${100 / days.length}%`, h: high + 2, minW: 0, gap: 1, justify: "end", help: about, label: about }, [
                    ui.box({ w: "full", h: Math.max(day.calls > day.failures ? 2 : 0, height(day.calls) - failed), radius: 2, fill: "accent", opacity: 0.45 }),
                    ...(failed > 0 ? [ui.box({ w: "full", h: failed, radius: 2, fill: "status-danger" })] : []),
                ]);
            })),
            ui.row({ w: "full" }, [quiet(date(days[0].day)), ui.spacer(), ...(days.length > 1 ? [quiet(date(days[days.length - 1].day))] : [])]),
        ]);
    }

    function page(width) {
        const project = (model.folder() || "").split("/").pop();
        const only = state.project && project !== "";
        const found = read("/figures", { days: state.days, project: only });
        const top = ui.row({ w: "full", gap: 7, align: "center" }, [
            ...PERIODS.map((days) => chip(days, t(days === 1 ? "figures.today" : "figures.days", { count: days }), state.days === days, () => show({ days }))),
            ui.spacer(),
            ...(project === "" ? [] : [ui.select({
                value: only ? "one" : "all", label: t("scope"), options: [{ value: "all", label: t("scope.all") }, { value: "one", label: project }], onChange: (event) => show({ project: event.value === "one" }),
            })]),
        ]);
        const all = found.json;
        if (all == null || all.extensions == null) {
            return ui.col({ w: "full", gap: 16 }, [top, waiting(found, model.refresh)]);
        }
        const tools = all.extensions.filter((own) => own.kind === "mcp");
        const skills = all.extensions.filter((own) => own.kind === "skill");
        const broken = tools.filter((own) => own.broken).sort((a, b) => b.failures - a.failures);
        const figure = (label, value, about, at) => ui.col({ key: `figure-${label}`, w: width >= 640 ? "25%" : "50%", px: 18, py: 14, gap: 2, minW: 0 }, [
            quiet(label, line), words(value, 24, { weight: "bold", tabular: true, noWrap: true }), quiet(about, line),
        ]);
        const cell = (text, w, props) => ui.row({ w, shrink: false, justify: "end" }, [quiet(text, { tabular: true, noWrap: true, ...props })]);
        const shown = state.allFigures ? tools : tools.slice(0, FIRST);
        const table = box([
            words(t("figures.each"), 13, { weight: "semibold" }),
            ui.row({ w: "full", gap: 8 }, [quiet("MCP", { grow: 1 }), cell(t("figures.calls"), 70), cell(t("figures.failures"), 70), cell(t("figures.time"), 92)]),
            ...shown.flatMap((own) => [
                ui.divider({}),
                ui.row({ key: `row-${own.key}`, w: "full", gap: 8, align: "center", minW: 0 }, [
                    ui.row({ grow: 1, shrink: true, minW: 0, gap: 9, align: "center" }, [face(own, 24), words(title(own), 13, { weight: "medium", ...line })]),
                    cell(I18n.Number(own.calls), 70, { color: "text-strong" }),
                    cell(percent(share(own)), 70, share(own) >= 0.05 && own.failures > 2 ? { color: "status-danger", weight: "semibold" } : { color: "text-strong" }),
                    cell(seconds(own.median), 92, { color: "text-strong" }),
                ]),
            ]),
            ...(tools.length === 0 ? [quiet(t("figures.none"))] : []),
            ...(tools.length > FIRST && !state.allFigures ? [ui.row({ w: "full", center: true }, [ui.button({ text: t("further"), variant: "ghost", size: "small", onPress: () => show({ allFigures: true }) })])] : []),
        ], width >= 860 ? { w: "56%", shrink: true } : {});
        const side = ui.col(width >= 860 ? { w: "44%", shrink: true, minW: 0, gap: 16 } : { w: "full", gap: 16 }, [
            box([
                ui.row({ gap: 6, align: "center" }, [words(t("figures.day"), 13, { weight: "semibold" }), quiet(t("figures.red"))]),
                bars(all.days),
            ]),
            ...(skills.length === 0 ? [] : [box([
                words(t("figures.skills"), 13, { weight: "semibold" }),
                ...skills.slice(0, 5).map((own) => ui.row({ key: `skill-${own.key}`, w: "full", gap: 9, align: "center", minW: 0 }, [
                    face(own, 24), words(title(own), 13, { weight: "medium", grow: 1, ...line }), cell(t("calls.skill", { count: I18n.Number(own.calls) }), 90),
                ])),
            ])]),
        ]);
        return ui.col({ w: "full", gap: 16 }, [
            top,
            ui.row({ w: "full", wrap: true, radius: 12, border: "border-weak" }, [
                figure(t("figures.calls"), I18n.Number(all.calls), all.shared ? t("figures.shared") : ""),
                figure(t("figures.failures"), I18n.Number(all.failures), t("figures.share", { share: percent(share(all)) })),
                figure(t("figures.time"), seconds(all.median), ""),
                figure(t("figures.idle"), I18n.Number(all.idle), t("figures.of", { count: I18n.Number(all.total) })),
            ]),
            box([
                words(t("figures.broken"), 13, { weight: "semibold" }),
                ...(broken.length === 0 ? [ui.row({ gap: 7, align: "center" }, [ui.icon("circle-check", { size: 15, color: "status-success" }), quiet(t("figures.fine"))])] : broken.map(repair)),
            ]),
            ui[width >= 860 ? "row" : "col"]({ w: "full", gap: 16, align: "start" }, [table, side]),
            quiet(t("figures.private"), { wrap: true }),
        ]);
    }

    return { page };
};
