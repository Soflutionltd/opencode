// How the user's extensions do: what is called, what fails, why, and what to do about it.

const ui = require("@opencode/ui");

const PERIODS = [1, 7, 30, 90];
const FIRST = 8;

exports.create = (model, base, look) => {
    const { I18n, state, read, show } = model;
    const { t, words, quiet, line, picture, waiting } = base;
    const share = (own) => (own.calls === 0 ? 0 : own.failures / own.calls);
    const percent = (value) => t("figures.percent", { count: I18n.Number(value * 100, { maxFraction: 1 }) });
    const seconds = (value) => (value == null ? "–" : t("figures.seconds", { count: I18n.Number(value / 1000, { maxFraction: value < 9950 ? 1 : 0 }) }));
    const title = (own) => (own.item != null ? own.item.name : own.key);
    const face = (own, size) => picture(own.item || { name: own.key, icon: null }, size);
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
        return ui.col({ key: `repair-${own.key}`, w: "full" }, [
            ...(at === 0 ? [look.rule({ fill: "border-base" })] : []),
            ui.row({ w: "full", gap: 12, py: 10, align: "center", minW: 0 }, [
                face(own, 34),
                ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [
                    words(title(own), 13, { weight: "semibold", ...line }),
                    quiet(`${t(`reason.${reason.kind}.about`)} ${t("figures.failed", { count: own.failures })}`, { wrap: true }),
                ]),
                ui.button({ text: t(open ? "figures.hide" : "figures.look"), label: `${t(open ? "figures.hide" : "figures.look")} ${title(own)}`, variant: "outline", shrink: false, onPress: () => show({ shownReasons: open ? null : own.key }) }),
                ui.button({ text: t("figures.repair"), label: `${t("figures.repair")} ${title(own)}`, variant: "contrast", shrink: false, onPress: () => task.spawn(model.repair, own, title(own)) }),
            ]),
            ...(open ? [reasons(own)] : []),
            look.rule(),
        ]);
    }

    function page(width) {
        const project = (model.folder() || "").split("/").pop();
        const only = state.project && project !== "";
        const found = read("/figures", { days: state.days, project: only });
        const top = ui.row({ w: "full", gap: 10, align: "center" }, [
            look.choice("days", t("spent.period"), PERIODS.map((days) => [days, t(days === 1 ? "figures.today" : "figures.days", { count: days })]), state.days, (days) => show({ days })),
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
        const date = (day) => I18n.Date(Date.parse(`${day}T12:00:00`), "monthDay");
        const label = (own) => ui.row({ grow: 1, shrink: true, minW: 0, gap: 9, align: "center" }, [face(own, 22), words(title(own), 13, { weight: "medium", ...line })]);
        const failed = (own) => {
            const alarm = share(own) >= 0.05 && own.failures > 2;
            return words(own.failures === 0 ? "0" : `${I18n.Number(own.failures)} · ${percent(share(own))}`, 13, { tabular: true, noWrap: true, ...(alarm ? { color: "status-danger", weight: "semibold" } : {}) });
        };
        const shown = state.allFigures ? tools : tools.slice(0, FIRST);
        const days = all.days.map((day) => ({
            key: day.day,
            about: `${date(day.day)} · ${t("calls", { count: I18n.Number(day.calls) })} · ${t("figures.failed", { count: I18n.Number(day.failures) })}`,
            parts: [{ value: day.failures, color: "status-danger" }, { value: day.calls - day.failures, color: "accent" }],
        }));
        const servers = ui.col({ w: "full", gap: 4 }, [
            look.title(t("figures.each"), tools.length > FIRST ? [ui.button({ text: t(state.allFigures ? "spent.fewer" : "all"), label: `${t("all")} ${t("figures.each")}`, variant: "ghost-muted", size: "small", onPress: () => show({ allFigures: !state.allFigures }) })] : []),
            tools.length === 0 ? quiet(t("figures.none")) : look.table(
                [{ name: "MCP" }, { name: t("figures.calls"), w: 80 }, { name: t("figures.failures"), w: 110 }, { name: t("figures.time"), w: 100 }],
                shown.map((own) => ({ key: own.key, cells: [label(own), I18n.Number(own.calls), failed(own), seconds(own.median)] })),
            ),
        ]);
        const used = skills.length === 0 ? null : ui.col({ w: "full", gap: 4 }, [
            look.title(t("figures.skills")),
            look.table([{ name: "Skill" }, { name: t("figures.uses"), w: 100 }], skills.slice(0, FIRST).map((own) => ({ key: own.key, cells: [label(own), I18n.Number(own.calls)] }))),
        ]);
        const beside = width >= 860 && used != null;
        return ui.col({ w: "full", gap: 18 }, [
            top,
            look.tiles([
                [t("figures.calls"), I18n.Number(all.calls), all.shared ? t("figures.shared") : ""],
                [t("figures.failures"), I18n.Number(all.failures), t("figures.share", { share: percent(share(all)) }), share(all) >= 0.05 && all.failures > 2],
                [t("figures.time"), seconds(all.median), ""],
                [t("figures.idle"), I18n.Number(all.idle), t("figures.of", { count: I18n.Number(all.total) })],
            ]),
            ui.col({ w: "full", gap: 12 }, [look.title(t("figures.day"), [quiet(t("figures.red"))]), look.bars(days, date(all.days[0].day), date(all.days[all.days.length - 1].day))]),
            ui.col({ w: "full", gap: 4 }, [
                look.title(t("figures.broken")),
                ...(broken.length === 0 ? [ui.row({ gap: 7, align: "center" }, [ui.icon("circle-check", { size: 15, color: "status-success" }), quiet(t("figures.fine"))])] : broken.map(repair)),
            ]),
            ...(beside ? [ui.row({ w: "full", gap: 40, align: "start" }, [ui.col({ w: "62%", shrink: true, minW: 0 }, [servers]), ui.col({ w: "38%", shrink: true, minW: 0 }, [used])])] : [servers, ...(used == null ? [] : [used])]),
            quiet(t("figures.private"), { wrap: true }),
        ]);
    }

    return { page };
};
