// How much of each subscription is left, whether it lasts, and what used it.

const ui = require("@opencode/ui");

const SITES = { "claude-agent": "https://claude.ai/settings/usage", openai: "https://chatgpt.com/codex/settings/usage" };
const PLANS = { promax: "Pro Max", prolite: "Pro Lite", edu: "Edu" };
const DAY = 24 * 3600;
// Legible on a light page and on a dark one.
const ALARM = ui.hex("#b07912");
const WIDE = 400;
const HIGH = 130;

exports.create = (model, base, look) => {
    const { I18n, state } = model;
    const { t, words, quiet, line, waiting } = base;
    const now = () => Date.now() / 1000;
    const plan = (own) => (own == null ? "" : PLANS[own] || own.slice(0, 1).toUpperCase() + own.slice(1));

    function left(seconds) {
        const minutes = Math.max(1, Math.round(seconds / 60));
        const [days, hours] = [Math.floor(minutes / 1440), Math.floor(minutes / 60) % 24];
        return days > 0 ? t("limits.in.days", { days, hours }) : hours > 0 ? t("limits.in.hours", { hours, minutes: minutes % 60 }) : t("limits.in.minutes", { minutes });
    }

    // Within a day the hour says enough.
    const moment = (at) => I18n.Date(at * 1000, at - now() < DAY / 2 ? "time" : "monthDayTime");

    function name(own, scoped) {
        const period = own.minutes === 10080 ? t("limits.week") : own.minutes < 1440 ? t("limits.session", { count: Math.round(own.minutes / 60) }) : t("limits.days", { count: Math.round(own.minutes / 1440) });
        if (own.scope != null) {
            return t("limits.only", { period, model: own.scope });
        }
        return scoped && own.minutes === 10080 ? t("limits.whole", { period }) : period;
    }

    function outlook(own) {
        const pace = own.pace;
        if (own.used >= 100) {
            return [t("limits.out"), true];
        }
        if (own.reset == null || pace == null || own.used < 1) {
            return [t("limits.fresh"), false];
        }
        if (pace.end == null) {
            return [t("limits.early"), false];
        }
        if (pace.empty == null) {
            return [t("limits.holds", { rest: look.percent(Math.max(0, 100 - pace.end)) }), false];
        }
        const when = moment(pace.empty);
        return [own.minutes < 1440 ? t("limits.empty", { when }) : t("limits.empty.day", { when, keep: look.percent(pace.keep, 1), daily: look.percent(pace.daily, 1) }), true];
    }

    function gauge(own, color, scoped) {
        const [text, alarm] = outlook(own);
        return ui.col({ key: `window-${own.id}`, w: "full", gap: 9, py: 13 }, [
            ui.row({ w: "full", gap: 10, align: "center" }, [
                words(name(own, scoped), 13, { weight: "semibold", ...line }), ui.spacer(),
                words(t("limits.left", { rest: look.percent(100 - own.used) }), 14, { weight: "semibold", tabular: true, noWrap: true }),
            ]),
            look.meter(own.used, alarm ? "status-warning" : color, own.pace == null ? null : own.pace.even),
            ui.row({ w: "full", gap: 14, align: "start" }, [
                quiet(text, { wrap: true, shrink: true, grow: 1, ...(alarm ? { color: ALARM, weight: "medium" } : {}) }),
                ...(own.reset == null ? [] : [quiet(t("limits.reset", { when: moment(own.reset), left: left(own.reset - now()) }), { noWrap: true, shrink: false })]),
            ]),
        ]);
    }

    function curve(own, color, wash) {
        const whole = own.minutes * 60;
        const start = own.reset - whole;
        const x = (at) => ((at - start) / whole) * WIDE;
        const y = (used) => HIGH - (Math.min(100, used) / 100) * (HIGH - 4);
        const points = [[0, y(0)], ...own.curve.map(([at, used]) => [x(at), y(used)]), [x(now()), y(own.used)]];
        const here = points[points.length - 1];
        const pace = own.pace || {};
        const ahead = pace.end == null ? [] : [pace.empty == null ? [WIDE, y(pace.end)] : [x(pace.empty), y(100)]];
        const days = Array.from({ length: 7 }, (_, at) => I18n.Date((start + at * DAY) * 1000, "monthDay"));
        return ui.row({ w: "full", gap: 8 }, [
            ui.col({ h: HIGH, justify: "between", align: "end", shrink: false }, [100, 50, 0].map((part) => quiet(look.percent(part), { size: 11, tabular: true, noWrap: true }))),
            ui.col({ grow: 1, minW: 0, gap: 5 }, [
                ui.canvas({
                    w: "full", h: HIGH, viewBox: [WIDE, HIGH], label: t("limits.curve"),
                    shapes: [
                        ...[0, 50, 100].map((part) => ({ kind: "line", from: [0, Math.min(HIGH - 0.5, y(part))], to: [WIDE, Math.min(HIGH - 0.5, y(part))], color: "border-weak", width: 1 })),
                        { kind: "line", from: [0, y(0)], to: [WIDE, y(100)], color: "border-base", width: 1, dash: [2, 4] },
                        { kind: "polygon", points: [...points, [here[0], HIGH], [0, HIGH]], fill: wash },
                        { kind: "polyline", points, color, width: 2, cap: "round", join: "round" },
                        ...ahead.map((to) => ({ kind: "line", from: here, to, color, width: 1.5, dash: [4, 4] })),
                    ],
                }),
                ui.row({ w: "full" }, days.map((day, at) => ui.row({ key: `day-${at}`, w: `${100 / 7}%`, minW: 0 }, [quiet(day, { size: 11, ...line })]))),
            ]),
        ]);
    }

    function account(own, at) {
        const color = look.color(own.maker, at);
        const week = own.windows.find((window) => window.id === "week" && window.reset != null);
        const site = SITES[own.provider];
        const projects = own.projects || [];
        const facts = [
            ...(own.paid == null ? [] : [[t("limits.paid"), own.paid.limit == null
                ? look.money(own.paid.used, own.paid.currency || "USD")
                : t("limits.paid.of", { used: look.money(own.paid.used, own.paid.currency || "USD"), limit: look.money(own.paid.limit, own.paid.currency || "USD") })]]),
            ...(own.free == null ? [] : [[t("limits.free", { count: own.free.count }), own.free.expires == null ? t("limits.free.about") : t("limits.free.until", { when: I18n.Date(own.free.expires * 1000, "monthDayTime") })]]),
            ...(week == null || week.ended.length === 0 ? [] : [[t("limits.past", { count: week.ended.length }), I18n.List(week.ended.map((used) => look.percent(used)))]]),
            ...(own.programs == null || own.programs.length === 0 ? [] : [[t("limits.programs"), I18n.List(own.programs.map(([program, share]) => `${program} ${look.percent(share)}`))]]),
        ];
        return ui.col({ key: `account-${own.provider}`, w: "full" }, [
            ui.row({ w: "full", h: 40, gap: 8, align: "center" }, [
                ui.box({ w: 10, h: 10, radius: 3, fill: color, shrink: false }),
                words(own.maker, 16, { weight: "semibold", role: "heading", shrink: false }),
                quiet(plan(own.plan), { size: 13, ...line }),
                ui.spacer(),
                ...(site == null ? [] : [ui.button({ text: t("limits.site"), icon: "arrow-up-right", variant: "ghost-muted", size: "small", label: `${t("limits.site")} ${own.maker}`, onPress: () => model.System.OpenExternal(site) })]),
            ]),
            look.rule(),
            ...(own.problem == null ? [] : [ui.row({ w: "full", py: 12, gap: 8, align: "start" }, [
                ui.icon("circle-exclamation", { size: 15, color: "status-warning", shrink: false }),
                quiet(t(`limits.problem.${own.problem}.${own.provider === "openai" ? "openai" : "anthropic"}`), { wrap: true, shrink: true }),
            ])]),
            ...own.windows.flatMap((window) => [gauge(window, color, own.windows.some((other) => other.scope != null)), look.rule()]),
            ...(week == null ? [] : [ui.row({ w: "full", gap: 32, py: 16, align: "start" }, [
                ui.col({ w: "62%", shrink: true, minW: 0, gap: 12 }, [
                    ui.col({ gap: 1 }, [words(t("limits.curve"), 13, { weight: "semibold" }), quiet(t("limits.curve.about"), { wrap: true })]),
                    curve(week, color, look.wash(own.maker, at)),
                ]),
                ui.col({ w: "38%", shrink: true, minW: 0, gap: 12 }, [
                    ui.col({ gap: 1 }, [words(t("limits.projects"), 13, { weight: "semibold" }), quiet(t("limits.projects.about"), { wrap: true })]),
                    ...(projects.length === 0 ? [quiet(t("limits.projects.none"), { wrap: true })] : projects.slice(0, 5).map((project, at) => ui.col({ key: `project-${at}`, w: "full", gap: 5 }, [
                        ui.row({ w: "full", gap: 8 }, [words(project.name || t("spent.alone"), 13, { grow: 1, ...line }), quiet(look.percent(project.share * 100), { tabular: true, noWrap: true })]),
                        ui.box({ w: "full", h: 4, radius: 2, fill: "surface-3" }, [ui.box({ w: `${Math.max(1, project.share * 100)}%`, h: 4, radius: 2, fill: color })]),
                    ]))),
                ]),
            ]), look.rule()]),
            ...(facts.length === 0 ? [] : [ui.row({ w: "full", gap: 24, py: 13, align: "start" }, facts.map(([label, value]) => ui.col({ key: `fact-${label}`, grow: 1, w: `${100 / facts.length}%`, shrink: true, minW: 0, gap: 2 }, [words(label, 13, { weight: "semibold", ...line }), quiet(value, { wrap: true })]))), look.rule()]),
        ]);
    }

    function page() {
        const found = model.limits();
        if (found.json == null || found.json.data == null) {
            return waiting(found, model.renew);
        }
        const accounts = found.json.data;
        const known = accounts.filter((own) => own.windows.length > 0 || own.problem != null);
        const read = Math.min(...accounts.filter((own) => own.at != null).map((own) => own.at));
        const top = ui.row({ w: "full", h: 28, gap: 12, align: "center" }, [
            quiet(t("limits.even"), { wrap: true, shrink: true, grow: 1 }),
            ...(Number.isFinite(read) ? [quiet(t("limits.read", { when: I18n.Date(read * 1000, now() - read < DAY / 2 ? "time" : "monthDayTime") }), { noWrap: true, shrink: false })] : []),
            ui.button({ text: t("limits.refresh"), variant: "outline", size: "small", shrink: false, loading: state.reading, onPress: model.renew }),
        ]);
        if (known.length === 0) {
            const idle = accounts.length === 0 && !state.reading;
            return ui.col({ w: "full", gap: 16 }, [top, idle ? ui.col({ w: "full", py: 60, gap: 4, align: "center" }, [words(t("limits.none"), 14, { weight: "semibold" }), quiet(t("limits.none.about"), { wrap: true, textAlign: "center" })]) : ui.row({ w: "full", py: 80, center: true }, [ui.loader({ label: t("loading") })])]);
        }
        return ui.col({ w: "full", gap: 26 }, [top, ...known.map(account)]);
    }

    return { page };
};
