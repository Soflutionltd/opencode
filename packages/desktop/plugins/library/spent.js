// Where the tokens go: by day, model, project and conversation.

const ui = require("@opencode/ui");

const PERIODS = [1, 7, 30, 90];
const FEW = 8;

exports.create = (model, base, look) => {
    const { I18n, state, show } = model;
    const { t, quiet, waiting } = base;
    const { money } = look;
    const worth = (own) => (own.value === 0 && own.unknown > 0 ? "–" : money(own.value));
    const place = (own) => own || t("spent.alone");
    const named = (maker, name) => (maker === "" ? name : `${maker} / ${name}`);

    // A formula in a title must not run in a spreadsheet.
    function cell(value) {
        const text = String(value == null ? "" : value);
        const safe = typeof value === "string" && /^[=+\-@\t]/.test(text) ? `'${text}` : text;
        return /[",\n;]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe;
    }

    function sheet(all) {
        const counts = (own) => [own.replies, own.tokens.input, own.tokens.output + own.tokens.reasoning, own.tokens.cache.read, own.tokens.cache.write, own.all, own.value.toFixed(4)];
        const rows = [
            ["kind", "name", "project", "model", "replies", "sent", "written", "cache read", "cache created", "tokens", "estimated USD"],
            ...all.buckets.flatMap((own) => Object.keys(own.makers).map((maker) => ["day", new Date(own.at).toISOString(), "", maker, "", "", "", "", "", own.makers[maker].all, own.makers[maker].value.toFixed(4)])),
            ...all.models.map((own) => ["model", named(own.maker, own.name), "", "", ...counts(own)]),
            ...all.projects.map((own) => ["project", place(own.name), "", "", ...counts(own)]),
            ...all.conversations.map((own) => ["conversation", own.title, place(own.project), named(own.maker, own.model), ...counts(own)]),
        ];
        return `${rows.map((row) => row.map(cell).join(",")).join("\n")}\n`;
    }

    function page() {
        const found = model.spent();
        const all = found.json == null ? null : found.json.data;
        const projects = all == null ? [] : all.projects;
        const top = ui.row({ w: "full", gap: 10, align: "center" }, [
            look.choice("period", t("spent.period"), PERIODS.map((days) => [days, t(days === 1 ? "spent.day" : "figures.days", { count: days })]), state.spentDays, (days) => show({ spentDays: days })),
            ui.spacer(),
            ui.select({
                value: state.spentProject == null ? "all" : `of-${state.spentProject}`, label: t("scope"),
                options: [{ value: "all", label: t("scope.all") }, ...projects.map((own) => ({ value: `of-${own.id}`, label: place(own.name) }))],
                onChange: (event) => show({ spentProject: event.value === "all" ? null : event.value.slice(3) }),
            }),
            ui.button({ text: t("spent.export"), variant: "outline", shrink: false, disabled: all == null, onPress: () => task.spawn(model.save, `arccode-${new Date().toISOString().slice(0, 10)}.csv`, sheet(all)) }),
        ]);
        if (all == null) {
            return ui.col({ w: "full", gap: 16 }, [top, waiting(found, model.renew)]);
        }
        const total = all.total;
        const cached = total.all === 0 ? 0 : (total.tokens.cache.read / total.all) * 100;
        const amount = state.spentBy === "value" ? money : look.short;
        const label = (at) => I18n.Date(at, all.hours ? "time" : "monthDay");
        const size = (own) => (own == null ? 0 : own[state.spentBy]);
        const chart = all.buckets.map((own) => ({
            key: own.at,
            about: [I18n.Date(own.at, all.hours ? "monthDayTime" : "monthDayYear"), ...all.makers.filter((maker) => size(own.makers[maker]) > 0).map((maker) => `${maker} ${amount(size(own.makers[maker]))}`)].join(" · "),
            parts: all.makers.map((maker, at) => ({ value: size(own.makers[maker]), color: look.color(maker, at) })),
        }));
        const share = (own) => look.percent(total.all === 0 ? 0 : (own.all / total.all) * 100);
        const written = (own) => own.tokens.output + own.tokens.reasoning;
        const whole = projects.reduce((sum, own) => sum + own.all, 0);
        const models = all.models.map((own) => ({
            key: `${own.maker}-${own.name}`,
            cells: [named(own.maker, own.name), I18n.Number(own.replies), look.short(own.tokens.input), look.short(written(own)), look.short(own.tokens.cache.read), look.short(own.tokens.cache.write), look.short(own.all), worth(own)],
        }));
        const conversations = state.spentAll ? all.conversations : all.conversations.slice(0, FEW);
        return ui.col({ w: "full", gap: 18 }, [
            top,
            look.tiles([
                ["Tokens", look.short(total.all), t("spent.cached", { share: look.percent(cached) })],
                [t("spent.value"), worth(total), t("spent.value.about")],
                [t("spent.saved"), money(Math.max(0, total.saved)), t("spent.saved.about")],
                ["Conversations", I18n.Number(total.conversations), t("spent.replies", { count: I18n.Number(total.replies) })],
            ]),
            ...(total.all === 0 ? [quiet(t("spent.none"))] : [
                ui.col({ w: "full", gap: 12 }, [
                    look.title(t(all.hours ? "spent.byHour" : "spent.byDay"), [
                        ...look.legend(all.makers),
                        look.choice("chart", t("spent.byDay"), [["all", "Tokens"], ["value", t("spent.worth")]], state.spentBy, (by) => show({ spentBy: by })),
                    ]),
                    look.bars(chart, label(all.buckets[0].at), label(all.buckets[all.buckets.length - 1].at)),
                ]),
                ui.col({ w: "full", gap: 4 }, [
                    look.title(t("spent.models")),
                    look.table([{ name: t("spent.model") }, { name: t("spent.answers"), w: 62 }, { name: t("spent.sent"), w: 62 }, { name: t("spent.written"), w: 54 }, { name: t("spent.read"), w: 70 }, { name: t("spent.kept"), w: 70 }, { name: "Total", w: 60 }, { name: t("spent.estimate"), w: 72 }], models),
                ]),
            ]),
            ...(projects.length === 0 ? [] : [ui.col({ w: "full", gap: 4 }, [
                look.title(t("spent.projects")),
                look.table([{ name: t("spent.project") }, { name: "Conversations", w: 100 }, { name: "Tokens", w: 90 }, { name: t("spent.share"), w: 70 }, { name: t("spent.estimate"), w: 90 }], projects.map((own) => ({
                    key: `of-${own.id}`, label: place(own.name), press: () => show({ spentProject: state.spentProject === own.id ? null : own.id }),
                    cells: [place(own.name), I18n.Number(own.conversations), look.short(own.all), look.percent(whole === 0 ? 0 : (own.all / whole) * 100), worth(own)],
                }))),
            ])]),
            ...(conversations.length === 0 ? [] : [ui.col({ w: "full", gap: 4 }, [
                look.title(t("spent.conversations"), all.conversations.length > FEW ? [ui.button({ text: t(state.spentAll ? "spent.fewer" : "all"), label: `${t("all")} ${t("spent.conversations")}`, variant: "ghost-muted", size: "small", onPress: () => show({ spentAll: !state.spentAll }) })] : []),
                look.table([{ name: "Conversation", part: "46%" }, { name: t("spent.project"), part: "22%" }, { name: t("spent.model"), part: "32%" }, { name: "Tokens", w: 60 }, { name: t("spent.share"), w: 44 }], conversations.map((own) => ({
                    key: own.id, label: own.title || "", press: () => model.visit(own.id),
                    cells: [own.title || own.id, place(own.project), named(own.maker, own.model), look.short(own.all), share(own)],
                }))),
            ])]),
            quiet(t("spent.about"), { wrap: true }),
        ]);
    }

    return { page };
};
