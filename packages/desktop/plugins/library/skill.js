// The page of a skill that is installed: when agents use it, what it holds, and each of its files.

const ui = require("@opencode/ui");

exports.create = (model, base) => {
    const { I18n, state, read, show } = model;
    const { t, words, quiet, line, picture, waiting } = base;

    const size = (bytes) => t("fact.size", { count: I18n.Number(Math.max(bytes / 1024, 0.1), { maxFraction: 1 }) });
    const frame = (children, props) => ui.col({ w: "full", radius: 12, border: "border-weak", fill: "surface-1", ...props }, children);

    function section(title, children) {
        return ui.col({ w: "full", gap: 9 }, [words(title, 14, { weight: "semibold", role: "heading" }), ...children]);
    }

    function overview(row, files, more) {
        const item = row.item;
        const counted = read("/figures", { days: 30 });
        const known = counted.json == null ? [] : counted.json.extensions || [];
        const figures = known.find((own) => own.kind === "skill" && own.key === row.key);
        const calls = figures == null ? 0 : figures.calls;
        const programs = files.filter((own) => own.program);
        const about = item == null ? null : item.about;
        const check = (title, text, action) => ui.row({ w: "full", px: 16, py: 12, gap: 14, align: "center" }, [
            ui.col({ grow: 1, shrink: true, minW: 0, gap: 2 }, [words(title, 13, { weight: "medium", wrap: true }), quiet(text, { wrap: true })]),
            ...(action == null ? [] : [action]),
        ]);
        const fact = (title, value) => ui.col({ gap: 2, pr: 40 }, [quiet(title, { noWrap: true }), words(value, 13, { noWrap: true })]);
        const open = () => show({ part: "files", file: programs[0].name });
        return ui.col({ w: "full", gap: 26 }, [
            ...(about == null || about === "" || about === row.description ? [] : [words(about, 13, { wrap: true, color: "text-base", selectable: true })]),
            section(t("skill.when"), [frame([words(row.description || t("does.unknown"), 13, { px: 16, py: 12, wrap: true, color: "text-base", selectable: true })])]),
            section(t("skill.safety"), [frame([
                programs.length > 0
                    ? check(t("check.scripts", { count: programs.length }), t("check.scripts.about"), ui.button({ text: t("skill.read"), variant: "outline", size: "small", shrink: false, onPress: open }))
                    : more ? check(t("skill.more"), t("skill.more.about")) : check(t("check.noScripts"), t("check.noScripts.about")),
                ...(row.origin === "library" ? [ui.divider({ mx: 16 }), check(t("check.version"), t("check.version.about"))] : []),
            ])]),
            ui.row({ w: "full", gap: 12, wrap: true }, [
                fact(t("skill.used"), t("calls.skill", { count: calls < 1000 ? calls : I18n.Number(calls) })),
                ...(item != null && item.license ? [fact(t("skill.license"), item.license)] : []),
                ...(item != null && item.repository ? [ui.button({ text: item.repository, icon: "github", variant: "outline", onPress: () => model.System.OpenExternal(`https://github.com/${item.repository}`) })] : []),
            ]),
        ]);
    }

    function content(asked, file) {
        const found = read("/installed/files", { ...asked, file: file.name });
        if (found.json == null || found.status === "error") {
            return waiting(found, model.refresh);
        }
        if (found.json.text == null) {
            return quiet(t("skill.unreadable"), { wrap: true });
        }
        const text = found.json.text;
        return /\.mdx?$/i.test(file.name)
            ? ui.markdown({ source: text.replace(/^---\n[\s\S]*?\n---\n*/, ""), size: "small" })
            : ui.code({ content: text, language: (/\.([a-z0-9]+)$/i.exec(file.name) || ["", "text"])[1], wrap: true, lineNumbers: true });
    }

    function pages(asked, files, width) {
        const file = files.find((own) => own.name === state.file) || files[0];
        if (file == null) {
            return quiet(t("skill.none"));
        }
        const across = width >= 700;
        const names = files.map((own) => ui.row(
            {
                key: `file-${own.name}`, w: "full", px: 10, py: 6, gap: 8, radius: 7, align: "center", minW: 0, role: "button", label: own.name, focusable: true, selected: own === file,
                hover: "surface-hover", ...(own === file ? { fill: "surface-2" } : {}), onPress: () => show({ file: own.name }),
            },
            [ui.icon(own.program ? "console" : "file-document", { size: 14, color: "icon-weak", shrink: false }), words(own.name, 12, { help: own.name, ...line })],
        ));
        return frame([ui[across ? "row" : "col"]({ w: "full", align: "stretch" }, [
            ui.col({ w: across ? 230 : "full", shrink: false, maxH: across ? 620 : 180, scrollY: true, pad: 8, gap: 1 }, names),
            ui.divider(across ? { vertical: true } : {}),
            ui.col({ key: `content-${file.name}`, grow: 1, shrink: true, minW: 0, w: across ? undefined : "full", maxH: 620, scrollY: true, pad: 18, gap: 12 }, [
                ui.row({ w: "full", gap: 10, align: "center" }, [words(file.name, 13, { weight: "semibold", ...line }), ui.spacer(), quiet(size(file.bytes), { noWrap: true })]),
                content(asked, file),
            ]),
        ])]);
    }

    function page(own, width) {
        const back = ui.row({ w: "full" }, [ui.button({ key: "back", text: t("back"), icon: "arrow-left", variant: "ghost-muted", size: "small", onPress: model.back })]);
        const found = read("/installed");
        if (found.json == null || found.json.skills == null) {
            return ui.col({ w: "full", gap: 16 }, [back, waiting(found, model.refresh)]);
        }
        const row = found.json.skills.find((one) => one.key === own.key && one.origin === own.origin && (one.scope || null) === own.scope);
        if (row == null) {
            return ui.col({ w: "full", gap: 16 }, [back, quiet(t("skill.gone"))]);
        }
        const title = row.item != null ? row.item.name : row.name || row.key;
        const asked = { key: own.key, scope: own.scope };
        const held = read("/installed/files", asked);
        const files = held.json == null ? null : held.json.files || [];
        const busy = state.busy.has(row.key);
        const origin = row.origin === "library" ? (row.item != null && row.item.publisher) || "" : row.origin === "hub" ? "" : row.scope == null ? t(`origin.${row.origin}`) : t(row.scope === "project" ? "scope.project" : "scope.all");
        const part = state.part;
        const tabs = [["overview", t("skill.overview")], ["files", files == null ? t("skill.files") : t("skill.files.count", { count: files.length })]];
        return ui.col({ w: "full", gap: 22 }, [
            back,
            ui.row({ w: "full", gap: 16, align: "center" }, [
                picture(row.item || { name: title, icon: null }, 56),
                ui.col({ grow: 1, shrink: true, minW: 0, gap: 3 }, [
                    words(title, 20, { weight: "bold", role: "heading", ...line }),
                    ...(origin === "" ? [] : [quiet(origin, line)]),
                ]),
                ...(row.scope == null ? [] : [ui.switch({ checked: row.on, disabled: busy, label: title, onChange: (event) => task.spawn(model.turn, "skill", row, event.checked) })]),
                ui.button({ text: t("skill.try"), variant: "contrast", shrink: false, disabled: !row.on || row.blocked === true, onPress: () => model.attempt(row, title) }),
            ]),
            ui.row({ w: "full" }, [ui.tabs({ items: tabs.map(([id, label]) => ({ id, label })), value: part, onChange: (event) => show({ part: event.value }) })]),
            ui.col({ key: `part-${part}`, w: "full" }, [files == null ? waiting(held, model.refresh) : part === "files" ? pages(asked, files, width) : overview(row, files, held.json.more === true)]),
        ]);
    }

    return { page };
};
