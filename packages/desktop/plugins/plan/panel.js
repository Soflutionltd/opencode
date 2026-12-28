// The plan's tab: read it, change it as Markdown, start it or discard it.

const ui = require("@opencode/ui");

const panel = {};

const LINE = Object.freeze({ size: 13, weight: "regular", lineHeight: 18, color: "text-muted" });

panel.leave = async function (env, sid) {
    const draft = env.drafts[sid];
    if (draft == null) {
        return;
    }
    if (draft.editor.Text() !== draft.was) {
        const T = env.I18n.T;
        const sure = await env.Dialog.ConfirmAsync({ title: T("leave.title"), body: T("leave.body"), confirmLabel: T("leave.confirm"), cancelLabel: T("cancel"), destructive: true });
        if (!sure || env.drafts[sid] !== draft) {
            return;
        }
    }
    delete env.drafts[sid];
    env.changed.Fire();
};

// Gives the version kept, or nothing when it was not.
panel.save = async function (env, sid) {
    const draft = env.drafts[sid];
    if (draft == null || draft.saving) {
        return null;
    }
    const text = draft.editor.Text();
    if (text.trim() === "") {
        env.Toast.Info(env.I18n.T("empty"));
        return null;
    }
    if (text === draft.was && env.plan(sid) && env.plan(sid).version === draft.from) {
        delete env.drafts[sid];
        env.changed.Fire();
        return draft.from;
    }
    draft.saving = true;
    env.changed.Fire();
    const res = await env.Server.RequestAsync("PUT", env.route(sid), { text, version: draft.from });
    draft.saving = false;
    if (res.ok) {
        delete env.drafts[sid];
    } else if (res.status !== 409) {
        env.failed(res);
    }
    env.changed.Fire();
    return res.ok ? res.json.data.version : null;
};

async function start(env, sid, plan) {
    // What the user is writing is what they mean to start.
    const version = env.drafts[sid] == null ? plan.version : await panel.save(env, sid);
    if (version == null) {
        return;
    }
    const res = await env.Server.RequestAsync("POST", `${env.route(sid)}/start`, { version });
    if (!res.ok) {
        env.failed(res);
    }
    env.changed.Fire();
}

async function discard(env, sid) {
    const T = env.I18n.T;
    if (!(await env.Dialog.ConfirmAsync({ title: T("discard.title"), body: T("discard.body"), confirmLabel: T("discard"), cancelLabel: T("cancel"), destructive: true }))) {
        return;
    }
    const res = await env.Server.RequestAsync("DELETE", env.route(sid));
    if (res.ok) {
        delete env.drafts[sid];
    } else {
        env.failed(res);
    }
    env.changed.Fire();
}

function none(env) {
    const T = env.I18n.T;
    return ui.col({ key: "plan-none", w: "full", h: "full", center: true, gap: 10, px: 32, fill: "bg-base" }, [
        ui.icon("checklist", { size: 24, color: "text-muted" }),
        ui.text(T("none"), { size: 14, lineHeight: 20, weight: "semibold", color: "text-chrome" }),
        ui.text(T(env.planning() ? "none.planning" : "about"), LINE, { wrap: true, textAlign: "center", maxW: 340 }),
        ...(env.planning() ? [] : [ui.button({ key: "plan-begin", text: T("menu"), variant: "neutral", mt: 4, onPress: () => env.begin() })]),
    ]);
}

panel.render = function (env, view, props) {
    const T = env.I18n.T;
    const sid = props.sessionId;
    const plan = env.plan(sid);
    const draft = env.drafts[sid];
    if (plan == null) {
        return env.read(sid).status === "loading" ? null : none(env);
    }
    // The agent wrote another one meanwhile.
    const passed = draft != null && draft.from !== plan.version;
    const state = draft != null ? "editing" : plan.started != null ? "started" : plan.edited ? "edited" : "written";
    const top = ui.row({ key: "plan-top", w: "full", h: 44, shrink: false, px: 16, gap: 6, align: "center" }, [
        ui.text(T(`state.${state}`), LINE, { grow: 1, truncate: true, shrink: true, minW: 0 }),
        ...(draft != null
            ? [
                  ui.button({ key: "plan-cancel", text: T("cancel"), size: "small", variant: "ghost-muted", onPress: () => panel.leave(env, sid) }),
                  ui.button({ key: "plan-save", text: T("save"), size: "small", variant: "neutral", loading: draft.saving === true, disabled: passed, onPress: () => panel.save(env, sid) }),
              ]
            : [
                  ui.button({ key: "plan-discard", text: T("discard"), size: "small", variant: "ghost-muted", onPress: () => discard(env, sid) }),
                  ui.button({ key: "plan-edit", text: T("edit"), icon: "pencil-line", size: "small", variant: "neutral", onPress: () => env.edit(sid, plan) }),
              ]),
        ui.button({ key: "plan-start", text: T(plan.started != null && draft == null ? "restart" : "start"), size: "small", variant: "contrast", disabled: passed, onPress: () => start(env, sid, plan) }),
    ]);
    const meanwhile = passed
        ? [
              ui.row({ key: "plan-passed", w: "full", shrink: false, px: 16, py: 8, gap: 6, align: "center", fill: "surface-2" }, [
                  ui.text(T("passed"), LINE, { color: "text-base", grow: 1, wrap: true, shrink: true, minW: 0 }),
                  ui.button({
                      key: "plan-theirs",
                      text: T("passed.theirs"),
                      size: "small",
                      variant: "ghost-muted",
                      shrink: false,
                      onPress: () => {
                          delete env.drafts[sid];
                          env.changed.Fire();
                      },
                  }),
                  ui.button({
                      key: "plan-mine",
                      text: T("passed.mine"),
                      size: "small",
                      variant: "neutral",
                      shrink: false,
                      onPress: () => {
                          draft.from = plan.version;
                          draft.was = null;
                          return panel.save(env, sid);
                      },
                  }),
              ]),
          ]
        : [];
    const body =
        draft != null
            ? ui.field({ key: "plan-field", w: "full", editor: draft.editor, label: T("title"), multiline: true, mono: true, keys: ["Escape", "Mod+S", "Mod+Enter"] })
            : view.Memo("plan-text", `${sid}:${plan.version}`, () => ui.markdown({ key: "plan-markdown", source: plan.text, w: "full" }));
    return ui.col({ key: "plan", w: "full", h: "full", fill: "bg-base" }, [
        top,
        ui.divider({ shrink: false }),
        ...meanwhile,
        ui.col({ key: `plan-scroll-${sid}-${draft != null}`, w: "full", grow: 1, minH: 0, scrollY: true, align: "center" }, [
            ui.col({ w: "full", maxW: 744, px: 20, pt: 16, pb: 32 }, [body]),
        ]),
    ]);
};

module.exports = panel;
