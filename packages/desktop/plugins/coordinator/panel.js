// The tasks' tab: what is done, who is at work, and a way to look at or stop each one.

const ui = require("@opencode/ui");

const panel = {};

const LINE = Object.freeze({ size: 13, weight: "regular", lineHeight: 18, color: "text-muted" });
const MARKS = Object.freeze({
    todo: { icon: "dash", color: "text-faint" },
    doing: { icon: "clock", color: "text-muted" },
    checking: { icon: "eye", color: "text-muted" },
    done: { icon: "circle-check", color: "status-success" },
    blocked: { icon: "warning", color: "status-warning" },
});

function none(env) {
    const T = env.I18n.T;
    return ui.col({ key: "tasks-none", w: "full", h: "full", center: true, gap: 10, px: 32, fill: "bg-base" }, [
        ui.icon(env.icon, { size: 24, color: "text-muted" }),
        ui.text(T("none"), { size: 14, lineHeight: 20, weight: "semibold", color: "text-chrome" }),
        ui.text(T(env.coordinating() ? "none.coordinating" : "about"), LINE, { wrap: true, textAlign: "center", maxW: 340 }),
        ...(env.coordinating() ? [] : [ui.button({ key: "tasks-begin", text: T("menu"), variant: "neutral", mt: 4, onPress: () => env.begin() })]),
    ]);
}

function line(env, sid, own, at) {
    const T = env.I18n.T;
    const mark = MARKS[own.status] || MARKS.todo;
    const child = own.sessionID;
    const files = own.files && own.files.length > 0 ? env.I18n.List(own.files) : null;
    return ui.row({ key: `task-${at}`, w: "full", gap: 12, px: 14, py: 12, align: "start" }, [
        ui.row({ w: 16, h: 20, shrink: false, center: true }, [
            own.running ? ui.loader({ size: 16, label: T("running") }) : ui.icon(mark.icon, { size: 16, color: mark.color }),
        ]),
        ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [
            ui.text(own.title, { size: 14, lineHeight: 20, weight: "medium", color: own.status === "done" ? "text-muted" : "text-chrome", wrap: true }),
            ui.text(own.running ? T("running") : T(`status.${own.status}`), LINE),
            ...(own.note ? [ui.text(own.note, LINE, { wrap: true, selectable: true })] : []),
            ...(files && own.status !== "done" ? [ui.text(files, LINE, { size: 12, color: "text-faint", truncate: true, w: "full" })] : []),
        ]),
        ...(child == null
            ? []
            : [
                  ui.row({ gap: 4, shrink: false, align: "center" }, [
                      ...(own.running
                          ? [ui.button({ key: `stop-${at}`, text: T("stop"), label: T("stopName", { name: own.title }), size: "small", variant: "ghost-muted", onPress: () => env.stop(child) })]
                          : []),
                      ui.button({ key: `see-${at}`, text: T("see"), label: T("seeName", { name: own.title }), size: "small", variant: "neutral", onPress: () => env.see(sid, child) }),
                  ]),
              ]),
    ]);
}

panel.render = function (env, view, props) {
    const T = env.I18n.T;
    const sid = props.sessionId;
    const tasks = env.tasks(sid);
    if (tasks.length === 0) {
        return none(env);
    }
    const done = tasks.filter((own) => own.status === "done").length;
    const busy = tasks.some((own) => own.running);
    const rows = tasks.flatMap((own, at) => (at === 0 ? [] : [ui.divider({ mx: 14, shrink: false })]).concat([line(env, sid, own, at)]));
    return ui.col({ key: "tasks", w: "full", h: "full", fill: "bg-base" }, [
        ui.row({ key: "tasks-top", w: "full", h: 44, shrink: false, px: 16, gap: 12, align: "center" }, [
            ui.text(T("count", { done, count: tasks.length }), LINE, { color: "text-base", weight: "medium", shrink: false }),
            ui.progressBar({ value: done, max: tasks.length, grow: 1, minW: 0, label: T("title") }),
            ...(busy ? [] : [ui.button({ key: "tasks-clear", text: T("clear"), size: "small", variant: "ghost-muted", onPress: () => env.clear(sid) })]),
        ]),
        ui.divider({ shrink: false }),
        ui.col({ key: `tasks-scroll-${sid}`, w: "full", grow: 1, minH: 0, scrollY: true, align: "center" }, [
            ui.col({ w: "full", maxW: 744, px: 4, pt: 4, pb: 24 }, rows),
        ]),
    ]);
};

module.exports = panel;
