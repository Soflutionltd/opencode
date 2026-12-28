// The page and the dialog, loaded once the user opens Settings > iPhone.

const ui = require("@opencode/ui");

const SMALL = Object.freeze({ size: 12, weight: "regular", lineHeight: 16, color: "text-muted" });
const ALERT = Object.freeze({
    size: 13,
    weight: "regular",
    lineHeight: 20,
    color: "status-danger",
    role: "alert",
    wrap: true,
});

function seen(ctrl, phone) {
    const minutes = Math.floor((ctrl.System.Now() - phone.seen) / 60000);
    if (minutes < 2) {
        return ctrl.I18n.T("seen.now");
    } else if (minutes < 60) {
        return ctrl.I18n.T("seen.minutes", { count: minutes });
    } else if (minutes < 60 * 24) {
        return ctrl.I18n.T("seen.hours", { count: Math.floor(minutes / 60) });
    }
    return ctrl.I18n.T("seen.days", { count: Math.floor(minutes / 60 / 24) });
}

function page(ctrl) {
    const { I18n, state } = ctrl;
    const rows = [
        ui.settingsRow(
            { id: "pairing", title: I18n.T("pair.title"), description: I18n.T("pair.description") },
            ui.button({ key: "settings-pair-device", text: I18n.T("pair.open"), variant: "neutral", onPress: ctrl.open })
        ),
        ...(state.phones || []).map((phone) =>
            ui.settingsRow(
                { id: `phone-${phone.id}`, title: phone.name, description: seen(ctrl, phone) },
                ui.button({
                    key: `phone-remove-${phone.id}`,
                    text: I18n.T("remove"),
                    variant: "ghost",
                    disabled: state.removing[phone.id] === true,
                    onPress: () => ctrl.remove(phone.id),
                })
            )
        ),
    ];
    if (state.away !== null) {
        rows.push(
            ui.settingsRow(
                {
                    id: "settings-phone-away",
                    title: I18n.T("away.title"),
                    description: I18n.T("away.description"),
                },
                ui.switch({
                    key: "phone-away-switch",
                    label: I18n.T("away.title"),
                    checked: state.away,
                    onChange: (event) => ctrl.setAway(event.checked === true),
                })
            )
        );
    }
    const screen = ctrl.screen();
    if (screen !== null) {
        rows.push(
            ui.settingsRow(
                {
                    id: "settings-keep-screen-active",
                    title: I18n.T("screenActive.title"),
                    description: I18n.T("screenActive.description"),
                },
                ui.switch({
                    key: "keep-screen-active-switch",
                    label: I18n.T("screenActive.title"),
                    checked: screen,
                    onChange: (event) => ctrl.setScreen(event.checked === true),
                })
            )
        );
    }
    const section = [ui.settingsList({ key: "pairing-list" }, rows)];
    if (state.failed) {
        section.push(
            ui.row({ gap: 8, align: "center", wrap: true }, [
                ui.text(I18n.T("list.error"), ALERT),
                ui.button({
                    key: "pairing-list-retry",
                    text: I18n.T("retry"),
                    variant: "ghost",
                    size: "small",
                    onPress: ctrl.load,
                }),
            ])
        );
    }
    if (state.screenFailed) {
        section.push(ui.text(I18n.T("screenActive.error"), ALERT));
    }
    return ui.col({ key: "pairing-section", w: "full", gap: 16 }, section);
}

// The code's frame also holds its progress and its failure, so the dialog keeps its size.
function frame(props, children) {
    return ui.col(
        { key: "pairing-qr-frame", w: "full", h: 368, radius: 6, fill: "surface-1", pad: 24, gap: 12, center: true, ...props },
        children
    );
}

function dialog(ctrl) {
    const { I18n, System, Qr, state } = ctrl;
    const code = state.code;
    const body = [];
    if (code !== null && code.status === "ready") {
        const left = Math.max(0, Math.ceil((code.until - System.Now()) / 1000));
        const time = `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
        // Scanners expect dark modules on a light quiet zone: black on white in every theme.
        body.push(
            frame({ fill: "bg-base", role: "img", label: I18n.T("qr") }, [
                ui.box({ w: 320, h: 320, fill: ui.hex("#ffffff") }, [
                    ui.icon(Qr.Encode(code.text).icon, { size: 320, color: ui.hex("#000000") }),
                ]),
            ]),
            ui.row({ w: "full", gap: 8, align: "center" }, [
                ui.text(I18n.T("expires", { time }), { ...SMALL, tabular: true }),
                ui.spacer(),
                ui.button({ key: "pairing-refresh", text: I18n.T("refresh"), variant: "ghost", onPress: ctrl.show }),
            ])
        );
    } else if (code !== null && code.status === "failed") {
        body.push(
            frame({}, [
                ui.text(I18n.T("error"), { ...ALERT, textAlign: "center" }),
                ui.button({ key: "pairing-retry", text: I18n.T("retry"), variant: "neutral", onPress: ctrl.show }),
            ])
        );
    } else {
        body.push(frame({ role: "status" }, [ui.loader({ size: 20 })]));
    }
    return ui.col({ key: "pairing-dialog", w: "full" }, [
        ui.row({ key: "pairing-dialog-header", w: "full", pad: 16 }, [
            ui.col({ grow: 1, shrink: true, minW: 0, gap: 4 }, [
                ui.text(I18n.T("pair.title"), {
                    size: 15,
                    weight: "medium",
                    lineHeight: 20,
                    tracking: -0.13,
                    color: "text-chrome",
                }),
                ui.text(I18n.T("dialog.description"), {
                    size: 13,
                    weight: "regular",
                    lineHeight: 20,
                    tracking: -0.04,
                    color: "text-muted",
                    wrap: true,
                }),
            ]),
            ui.box(
                {
                    key: "pairing-dialog-close",
                    role: "button",
                    label: I18n.T("common.close"),
                    w: 20,
                    h: 20,
                    mt: -2,
                    mr: -2,
                    radius: 4,
                    center: true,
                    hover: "surface-hover",
                    onPress: ctrl.close,
                },
                [ui.icon("dialog-close", { size: 16, color: "icon-weak" })]
            ),
        ]),
        ui.col({ key: "pairing-dialog-body", w: "full", gap: 16, px: 16, pb: 16 }, body),
    ]);
}

module.exports = { page, dialog };
