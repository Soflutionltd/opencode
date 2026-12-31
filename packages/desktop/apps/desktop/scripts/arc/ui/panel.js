"use strict"
const get = (s) => document.querySelector(s)
const body = get("section"),
  modal = get("dialog"),
  search = get("#search")
let fr = false,
  page = "extensions",
  local = false,
  db,
  tab = "mcp",
  busy = false
const t = (en, french) => (fr ? french : en)
const node = (tag, cls = "", label = "") => {
  const element = document.createElement(tag)
  element.className = cls
  element.textContent = label
  return element
}
function notice(message = "", error = false) {
  const target = get("#status")
  target.textContent = message
  target.className = error ? "error" : ""
}
async function run(fn) {
  if (busy) return
  busy = true
  try {
    await fn()
  } catch (error) {
    if (modal.open) modal.close()
    const reason = {
      archive: t("Choose a Claude or ChatGPT ZIP or JSON with readable chats.", "Choisis un ZIP ou JSON Claude ou ChatGPT contenant des discussions lisibles."),
      large: t("Archive exceeds the 256 MiB limit.", "L’archive dépasse la limite de 256 Mio."),
      changed: t("File changed. Preview it again.", "Le fichier a changé. Vérifie à nouveau l’aperçu."),
      offline: t("Arc’s local service is unavailable. Reopen settings and check the preview.", "Service local indisponible. Rouvre les réglages et vérifie l’aperçu."),
      partial: t("Import interrupted. Preview again to check which chats were saved.", "Import interrompu. Relance l’aperçu pour vérifier les discussions enregistrées."),
      url: t(
        "Enter a public HTTPS URL without credentials or query parameters.",
        "Saisissez une adresse HTTPS publique sans identifiants ni paramètres.",
      ),
      folder: t("Choose a local folder first.", "Choisissez d’abord un dossier local."),
      name: t(
        "Choose a unique name using letters, numbers, underscores or hyphens.",
        "Choisissez un nom unique avec des lettres, chiffres, tirets ou tirets bas.",
      ),
      skill: t("Choose a folder containing SKILL.md.", "Choisissez un dossier contenant SKILL.md."),
      plugin: t("Enter a package with its exact version.", "Précisez le paquet et sa version exacte."),
      browser: t("Rocketwright is not available on this Mac.", "Rocketwright est indisponible sur ce Mac."),
      connect: t("Connection not confirmed by the provider.", "Connexion non confirmée par le fournisseur."),
      rule: t("Check the server and tool name.", "Vérifiez le nom du serveur et de l’outil."),
    }
    notice(
      reason[error.message] ||
        t(
          "Action failed. Check the source, project and permissions.",
          "Échec de l’action. Vérifiez la source, le projet et les autorisations.",
        ),
      true,
    )
  } finally {
    busy = false
  }
}
function button(label, fn, cls = "") {
  const el = node("button", cls, label)
  el.onclick = () => run(fn)
  return el
}
async function call(op, fields = {}) {
  const answer = await window.webkit.messageHandlers.arc.postMessage({ op, local, ...fields })
  if (answer?.failure) throw Error(answer.failure)
  return answer
}
function title(value) {
  body.append(node("h2", "", value))
}
function paragraph(value) {
  return node("p", "", value)
}
function copy(label, hint) {
  const el = node("div", "content")
  el.append(node("b", "", label))
  if (hint) el.append(node("div", "description", hint))
  return el
}
function row(label, hint, icon) {
  const el = node("div", "line")
  if (icon) el.append(node("span", "badge", icon))
  el.append(copy(label, hint))
  return el
}
function field(name, tag = "input", value = "") {
  const label = node("label", "", name)
  const input = node(tag)
  input.value = value
  label.append(input)
  modal.append(label)
  return input
}
function options(labels, current, fn) {
  const select = node("select")
  for (const [key, label] of Object.entries(labels)) select.add(new Option(label, key))
  select.value = current
  if (fn) select.onchange = () => run(() => fn(select.value))
  return select
}
function sheet(label) {
  modal.replaceChildren(node("h2", "", label))
  modal.showModal()
}
function footer(action, fn) {
  const controls = node("div", "controls")
  controls.append(button(t("Close", "Fermer"), () => modal.close(), "outline"))
  if (action) controls.append(button(action, fn, "primary"))
  modal.append(controls)
}
const matches = (...parts) => parts.join(" ").toLowerCase().includes(search.value.trim().toLowerCase())
const effects = () => ({ allow: t("Allow", "Autoriser"), ask: t("Ask", "Demander"), deny: t("Block", "Bloquer") })
const origins = () => ({
  global: t("All projects", "Tous les projets"),
  project: t("Project", "Projet"),
  protected: t("Built-in protection", "Protection intégrée"),
  sensitive: t("Sensitive command", "Commande sensible"),
  builtin: "ArcCode",
  engine: t("Agent or managed policy", "Agent ou politique imposée"),
})
const actions = () => ({
  read: t("Read project files", "Lire les fichiers du projet"),
  edit: t("Edit files", "Modifier les fichiers"),
  shell: t("Run a command", "Exécuter une commande"),
  external_directory: t("Access another folder", "Accéder à un autre dossier"),
  mcp: t("Other MCP tools", "Autres outils MCP"),
  "mcp.memorypilot.search_memory": t("Search project notes", "Rechercher dans la mémoire du projet"),
  "mcp.memorypilot.add_memory": t("Save a project note", "Mémoriser une note du projet"),
})
function label(action) {
  const name = actions()[action]
  if (name) return name
  if (action === "mcp.discovery") return t("Find MCP tools", "Rechercher des outils MCP")
  if (action === "mcp.opaque") return t("Unidentified MCP operation", "Opération MCP non identifiée")
  const system = action.match(/^(?:mcp\.)?(?:mcphub[._])+(.+)$/i)
  if (system) return "MCP Hub · " + system[1]
  if (/^mcp\.memorypilot\./i.test(action)) return pages().memory + " · " + action.slice(16)
  return action
}
const pages = () => ({
  // What is left of the first extensions page: the others are in the library.
  extensions: t("Browser", "Navigateur"),
  memory: t("Memory", "Mémoire"),
  rules: t("Rules", "Règles"),
  archive: t("Import chats", "Importer des chats"),
})
const kinds = () => ({
  mcp: "MCP",
  skill: "Skills",
  plugin: "Plugins",
})
const tabs = () =>
  page === "rules"
    ? {
        permissions: t("Permissions", "Autorisations"),
        instructions: t("Rules", "Règles"),
        guards: t("Hooks", "Hooks"),
        history: t("History", "Historique"),
      }
    : {}
const isProject = () => local && !!db.folder
function switchPage(key) {
  page = key
  tab = key === "extensions" ? "mcp" : Object.keys(tabs())[0]
  search.value = key === "extensions" ? pages()[key] : ""
  notice()
  render()
}
async function loadSettings() {
  try {
    return await call("list")
  } catch (error) {
    if (!local || error.message !== "folder") throw error
    const global = await call("list", { local: false })
    local = false
    return { ...global, missingFolder: true }
  }
}
async function reload() {
  db = await loadSettings()
  render()
}
async function save(patch) {
  const reply = await call("save", { state: { ...db.state, ...patch } })
  if (!reply.saved) throw Error("save")
  modal.close()
  await reload()
  notice(
    patch.items || "instructions" in patch || "preferences" in patch || "memory" in patch
      ? t(
          "Saved. Restart ArcCode to reload extensions and rules.",
          "Enregistré. Redémarrez ArcCode pour recharger les extensions et les règles.",
        )
      : t(
          "Saved. The next action will use the new rules.",
          "Enregistré. Les nouvelles règles s’appliquent dès la prochaine action.",
        ),
  )
}
function render() {
  if (db.missingFolder)
    notice(
      t(
        "Project folder unavailable. Showing personal settings.",
        "Dossier indisponible. Affichage des réglages personnels.",
      ),
      true,
    )
  const sidebar = get("aside"),
    header = get("header"),
    nav = get("nav")
  sidebar.replaceChildren(node("small", "", t("Assistant settings", "Paramètres de l’assistant")))
  for (const [key, name] of Object.entries(pages())) {
    const entry = button(name, () => switchPage(key), key === page ? "current" : "")
    entry.prepend(node("span", "", { extensions: "◫", memory: "◎", rules: "◇", archive: "⇩" }[key]))
    sidebar.append(entry)
  }
  const scopes = { global: t("All projects", "Tous les projets") }
  if (db.folder) scopes.project = page === "memory" && db.folder === "RustCode" ? "Arc" : db.folder
  scopes.choose = t("Choose a folder…", "Choisir un dossier…")
  const scope = options(scopes, local ? "project" : "global", async (key) => {
    if (key === "choose" && !(await call("folder"))) return render()
    local = key !== "global"
    notice()
    await reload()
  })
  scope.setAttribute("aria-label", t("Scope", "Portée"))
  header.replaceChildren(node("h1", "", pages()[page]), scope)
  if (page === "rules") header.append(button("＋ " + addRuleLabel(), newRule, "primary"))
  search.placeholder = t("Search for an action or a rule", "Rechercher une action ou une règle")
  search.setAttribute("aria-label", search.placeholder)
  get("#filter").hidden = page !== "rules" || tab === "instructions"
  nav.replaceChildren()
  for (const [key, name] of Object.entries(tabs())) {
    const el = button(
      name,
      () => {
        tab = key
        render()
      },
      key === tab ? "current" : "",
    )
    nav.append(el)
  }
  draw()
}
function draw() {
  body.replaceChildren()
  if (page === "extensions") extensions()
  if (page === "rules") rules()
  if (page === "memory") memory()
  if (page === "archive") archivePage()
}

function archiveDropped() {
  if (page === "archive" && get(".archive-drop")) run(() => previewArchive("dropArchive"))
}
function archivePage() {
  get("header").replaceChildren(node("h1", "", t("Import chats into Arc", "Importer des chats dans Arc")))
  const drop = node("div", "archive-drop")
  drop.append(node("h2", "", t("Drop your Claude or ChatGPT export here", "Dépose ici ton export Claude ou ChatGPT")),
    paragraph(t("ZIP or JSON, processed on this Mac (256 MiB max, 16 MiB per attachment)", "ZIP ou JSON analysé sur ce Mac (256 Mio maximum, 16 Mio par pièce jointe)")),
    button(t("Choose file…", "Choisir un fichier…"), () => previewArchive("chooseArchive"), "archive-action"))
  body.replaceChildren(node("b", "archive-step", t("Step 1 of 2 · Choose an archive", "Étape 1 sur 2 · Choisir une archive")), drop,
    node("h3", "", t("Where to find your export", "Où trouver ton archive ?")),
    paragraph(t("ChatGPT: Settings → Data Controls → Export Data", "ChatGPT : Paramètres → Gestion des données → Exporter les données")),
    paragraph(t("Claude: Settings → Privacy → Export data", "Claude : Paramètres → Confidentialité → Exporter les données")),
    paragraph(t("Review the chats before confirming.", "Tu pourras vérifier la liste avant de confirmer l’import.")))
}
async function previewArchive(op) {
  const filename = await call(op)
  if (!filename) return
  notice(t("Reading archive…", "Lecture de l’archive…"))
  const { rows, fingerprint, skipped } = await call("archive")
  notice()
  get("header").replaceChildren(node("h1", "", t("Review chats", "Vérifier les discussions")))
  const list = node("div", "archive-list"), toolbar = node("div", "archive-bar"), footer = node("div", "archive-bar")
  const selected = new Set()
  const confirm = button("", async () => {
    const selection = [...selected]
    archivePage()
    notice(t("Importing…", "Import en cours…"))
    const { count } = await call("archive", { selection, fingerprint })
    notice(t(`Chats imported into Arc: ${count} / ${selection.length}`, `Discussions importées dans Arc : ${count} / ${selection.length}`))
  }, "archive-action")
  function update() {
    const n = selected.size
    confirm.disabled = !n || n > 13000
    confirm.textContent = n > 13000 ? t("Select up to 13,000 chats", "Sélectionne 13 000 discussions au maximum") : t(`Import ${n} chat${n === 1 ? "" : "s"}`, `Importer ${n} discussion${n > 1 ? "s" : ""}`)
  }
  function choose(all) {
    for (const box of list.querySelectorAll("input:enabled")) {
      box.checked = all
      if (all) selected.add(box.value)
      else selected.delete(box.value)
    }
    update()
  }
  const dates = new Intl.DateTimeFormat(fr ? "fr" : "en", { dateStyle: "medium" })
  for (const row of rows) {
    const line = node("label"), box = node("input"), name = node("span", "", row.title)
    box.type = "checkbox"
    box.value = row.id
    box.disabled = row.known
    box.onchange = () => {
      if (box.checked) selected.add(row.id)
      else selected.delete(row.id)
      update()
    }
    if (row.missing) name.append(node("small", "", t(`Unavailable attachments: ${row.missing}`, `Pièces jointes indisponibles : ${row.missing}`)))
    line.append(box, name, node("time", "", row.known ? t("Already imported", "Déjà importée") : dates.format(row.date)))
    list.append(line)
  }
  choose(true)
  const known = rows.length - selected.size
  toolbar.append(node("b", "", t(`New: ${selected.size} · Already imported: ${known}`, `Nouvelles : ${selected.size} · Déjà importées : ${known}`)),
    button(t("Select all", "Tout sélectionner"), () => choose(true)), button(t("None", "Aucune"), () => choose(false)))
  footer.append(button(t("‹ Back", "‹ Retour"), archivePage), confirm)
  const sources = [...new Set(rows.map(row => row.source))].join(", ")
  body.replaceChildren(node("b", "archive-step", t("Step 2 of 2", "Étape 2 sur 2") + ` · ${sources} / ${filename}`), toolbar, list,
    paragraph(t("Only in Arc on Mac and iPhone. Nothing is added to memory automatically.", "Uniquement dans Arc sur Mac et iPhone. Aucun ajout automatique à la mémoire.")), footer)
  if (skipped) notice(t(`Unreadable or empty chats: ${skipped}`, `Discussions illisibles ou vides : ${skipped}`), true)
}
function catalog() {
  const skills = [
    ["review", t("Code review", "Revue de code"), "Inspect a change for regressions", "Rechercher les régressions"],
    [
      "release",
      t("Release checklist", "Vérifications avant livraison"),
      "Prepare release checks",
      "Préparer les contrôles de livraison",
    ],
    [
      "a11y",
      t("Accessibility", "Accessibilité"),
      "Audit keyboard access and readability",
      "Vérifier le clavier et la lisibilité",
    ],
    ["debug", t("Diagnosis", "Diagnostic"), "Isolate a reproducible failure", "Isoler une erreur reproductible"],
  ]
  const plugins = ["cloudflare", "s3", "vercel"].map((key) => ({
    kind: "plugin",
    name: key + "-artifacts",
    label: { cloudflare: "Cloudflare", s3: "S3", vercel: "Vercel" }[key] + " Artifacts",
    en: "Publish artifacts",
    fr: "Publier des fichiers",
    source: "git+https://github.com/anomalyco/opencode.git#path:packages/plugins/" + key + "-artifacts",
  }))
  return [
    {
      kind: "mcp",
      name: "rocketwright",
      label: t("Browser", "Navigateur"),
      source: "builtin:rocketwright",
      en: "Use connected browser profiles with Rocketwright",
      fr: "Utiliser les profils connectés avec Rocketwright",
    },
    ...connectors,
    ...skills.map(([name, label, en, fr]) => ({ name, label, en, fr, kind: "skill", source: db.catalog + "/" + name })),
    ...plugins,
  ]
}
async function verifyBrowser() {
  notice(t("Checking browser connection…", "Vérification de la connexion au navigateur…"))
  const reply = await call("browser")
  const messages = {
    offline: t("No browser profile is currently connected.", "Aucun profil de navigateur connecté pour le moment."),
    unknown: t("Unable to verify the browser connection.", "Impossible de vérifier la connexion au navigateur."),
    disabled: t("Browser access is disabled.", "L’accès au navigateur est désactivé."),
    unconfigured: t("Browser access is not configured.", "L’accès au navigateur n’est pas configuré."),
    launcher: t("Rocketwright is unavailable on this Mac.", "Rocketwright est indisponible sur ce Mac."),
  }
  notice(
    reply.status === "connected"
      ? t("Connected browser profiles", "Profils de navigateur connectés") + " · " + reply.profiles
      : (messages[reply.status] ?? messages.unknown),
    reply.status === "unknown",
  )
}
function skillOrigin(item) {
  if (item.kind !== "skill") return ""
  if (item.origin === "perso") return t("Personal", "Personnel")
  if (item.origin === "vendor") return t("Third-party", "Tiers")
  if (!item.origin?.startsWith("plugin:")) return ""
  const plugin = item.origin.slice(7)
  const kind = item.name.includes(":agent:") ? t("Subagent", "Sous-agent") : t("Plugin", "Plugin")
  return kind + " · " + plugin
}
function managedRow(item) {
  const hint = item.disabled ? t("Disabled", "Désactivé") : t("Read only", "Lecture seule")
  if (item.kind !== "mcp" || item.name !== "rocketwright")
    return row(item.name, [skillOrigin(item), hint].filter(Boolean).join(" · "), item.name[0].toUpperCase())
  const line = row(
    t("Browser", "Navigateur"),
    item.disabled ? hint : t("Managed by your organization", "Géré par votre organisation"),
    "↗",
  )
  if (!item.disabled) line.append(button(t("Verify connection", "Vérifier la connexion"), verifyBrowser, "outline"))
  return line
}
function extensions() {
  if (db.internal)
    body.append(
      paragraph(
        t(
          "Your organization manages these extensions. Personal connections are kept separate.",
          "Votre organisation gère ces extensions. Les connexions personnelles restent séparées.",
        ),
      ),
    )
  const available = catalog()
  for (const kind of [tab]) {
    const filtered = available.filter((i) => i.kind === kind && matches(i.name, i.label, i.en, i.fr, kinds()[kind]))
    const items = (db.internal ? db.managed : db.state.items).filter((i) => i.kind === kind)
    const installed = items.filter(
      (i) =>
        matches(i.name, i.source, kinds()[kind], skillOrigin(i)) ||
        filtered.some((j) => (db.internal ? j.name === i.name : j.source === i.source)),
    )
    if (installed.length) {
      title(kinds()[kind])
      for (const item of installed) body.append(db.internal ? managedRow(item) : card(item, true))
    }
    const suggestions = filtered.filter((i) => !items.some((j) => j.source === i.source || j.name === i.name))
    if (suggestions.length && !db.internal) {
      title(t("Recommended", "Recommandés"))
      const grid = node("div", "grid")
      for (const item of suggestions) grid.append(card(item, false))
      body.append(grid)
    }
  }
  if (body.children.length === (db.internal ? 1 : 0))
    body.append(paragraph(t("No matches at this scope.", "Aucun résultat pour cette portée.")))
  if (tab === "mcp" && !db.internal && !db.bundled)
    body.prepend(
      paragraph(
        t(
          "An integrated component is missing. Check your ArcCode installation.",
          "Un composant intégré manque. Vérifiez votre installation d’ArcCode.",
        ),
      ),
    )
}
function card(item, installed) {
  const info = catalog().find((i) => i.kind === item.kind && i.source === item.source) ?? item
  const el = button("", () => details(item, installed), "item")
  const badge = node("span", "badge", info.icon ? "" : (info.label ?? item.name)[0].toUpperCase())
  if (info.icon) {
    const img = node("img")
    img.alt = ""
    img.src = info.name + ".svg"
    badge.append(img)
  }
  el.append(badge, copy(info.label ?? item.name, (fr ? info.fr : info.en) ?? item.source))
  el.append(
    installed
      ? node("span", "chip", item.disabled ? t("Disabled", "Désactivé") : t("Configured", "Configuré"))
      : node("span", "plus", "＋"),
  )
  return el
}
function details(item, installed) {
  const info = catalog().find((i) => i.source === item.source) ?? item
  sheet(info.label ?? item.name)
  const browser = item.kind === "mcp" && item.source === "builtin:rocketwright"
  if (browser) {
    modal.append(
      paragraph(
        t(
          "ArcCode includes Rocketwright. Connect the extension in your browser and enable access only for trusted projects. The agent can interact with signed-in pages.",
          "ArcCode inclut Rocketwright. Connectez l’extension dans votre navigateur et réservez l’accès aux projets de confiance. L’agent peut agir sur les pages où vous êtes connecté.",
        ),
      ),
    )
    if (!db.browserAvailable) {
      modal.append(
        paragraph(
          t(
            "The browser engine is missing or incomplete. Update or reinstall ArcCode.",
            "Le moteur du navigateur est absent ou incomplet. Mettez à jour ou réinstallez ArcCode.",
          ),
        ),
      )
    }
  } else
    modal.append(
      paragraph(item.source),
      paragraph(
        {
          mcp: t(
            "The server receives the arguments sent to its tools. Sign-in may be required.",
            "Le serveur reçoit les arguments transmis à ses outils. Une connexion peut être nécessaire.",
          ),
          skill: t("This skill can guide the agent once loaded.", "Ce skill peut guider l’agent une fois chargé."),
          plugin: t(
            "This plugin can run code with your account permissions. Only enable trusted sources.",
            "Ce plugin peut exécuter du code avec vos droits. Activez uniquement une source de confiance.",
          ),
        }[item.kind],
      ),
    )
  const others = db.state.items.filter((i) => i !== item)
  if (installed) {
    modal.append(
      button(t("Remove from this scope", "Retirer de cette portée"), () => save({ items: others }), "outline"),
    )
    if (browser && !item.disabled) {
      modal.append(
        button(
          t("Verify connection", "Vérifier la connexion"),
          () => {
            modal.close()
            return verifyBrowser()
          },
          "outline",
        ),
      )
    } else if (item.kind === "mcp" && !item.disabled && db.folder && (info.label || item.access === "oauth")) {
      modal.append(
        button(
          t("Connect and verify", "Connecter et vérifier"),
          async () => {
            modal.close()
            notice(t("Waiting for the provider…", "En attente du fournisseur…"))
            const reply = await call("connect", { value: item.name })
            if (reply.connected) notice(item.name + " · " + t("Connected", "Connecté"))
          },
          "outline",
        ),
      )
    }
  }
  if (browser && !db.browserAvailable && (!installed || item.disabled)) return footer()
  footer(!installed ? t("Add", "Ajouter") : item.disabled ? t("Enable", "Activer") : t("Disable", "Désactiver"), () => {
    const entry = {
      kind: item.kind,
      name: item.name,
      source: item.source,
      access: item.access,
      disabled: installed ? !item.disabled : false,
    }
    return save({ items: [...others, entry] })
  })
}
function inheritedText(label, text) {
  const block = node("details", "inherited")
  block.append(node("summary", "", label), node("div", "", text))
  body.append(block)
}
function ruleEditor() {
  editor("instructions", local ? t("Project rules", "Règles du projet") : t("Personal rules", "Règles personnelles"))
  const inherited = db.inherited
  if (!db.internal && !(local && db.global.instructions)) return
  title(t("Inherited rules · Read only", "Règles héritées · Lecture seule"))
  if (local && db.global.instructions)
    inheritedText(t("Personal rules · All projects", "Règles personnelles · Tous les projets"), db.global.instructions)
  if (!db.internal) return
  if (inherited?.unavailable) {
    body.append(paragraph(t("Unable to read organization rules.", "Impossible de lire les règles de l’organisation.")))
    return
  }
  if (!inherited?.documents.length && !inherited?.policies.length) {
    body.append(paragraph(t("No organization rules configured.", "Aucune règle d’organisation configurée.")))
    return
  }
  for (const doc of inherited.documents) {
    const name =
      doc.origin === "organization" ? t("Organization", "Organisation") : t("Tool routing", "Routage des outils")
    inheritedText(name, doc.text)
  }
  if (!inherited.policies.length) return
  const block = node("details", "inherited")
  block.append(
    node(
      "summary",
      "",
      t("Organization permissions", "Autorisations de l’organisation") + " · " + inherited.policies.length,
    ),
  )
  const names = new Map([
    ["mcp.use", t("Use MCP servers", "Utiliser les serveurs MCP")],
    ["skill.use", t("Use skills", "Utiliser les skills")],
    ["websearch.use", t("Search the web", "Rechercher sur le Web")],
    ["plugin.use", t("Use plugins", "Utiliser les plugins")],
    ["tool.use", t("Use tools", "Utiliser les outils")],
    ["integration.connect", t("Connect services", "Connecter des services")],
  ])
  for (const policy of inherited.policies) {
    const subject = policy.resource === "*" ? t("All resources", "Toutes les ressources") : policy.resource
    const line = row(names.get(policy.action) ?? t("Permission", "Autorisation"), subject + " · " + policy.action)
    line.append(node("span", policy.effect, effects()[policy.effect]))
    block.append(line)
  }
  body.append(block)
}
function rules() {
  if (tab === "instructions") return ruleEditor()
  if (tab === "history") {
    body.append(
      paragraph(
        t(
          "Last 200 decisions. Commands, paths and arguments are not recorded.",
          "Les 200 dernières décisions. Les commandes, chemins et arguments ne sont pas enregistrés.",
        ),
      ),
    )
    for (const entry of db.history) {
      if (!matches(label(entry.action), entry.action, effects()[entry.effect])) continue
      const line = row(
        label(entry.action),
        new Date(entry.time).toLocaleString(fr ? "fr" : "en") + " · " + origins()[entry.origin],
      )
      line.append(node("span", entry.effect, effects()[entry.effect]))
      body.append(line)
    }
    if (body.children.length === 1) body.append(paragraph(t("No decisions yet.", "Aucune décision pour le moment.")))
    return
  }
  const checks = [
    [
      t("Read or edit secret files", "Lire ou modifier les fichiers de secrets"),
      t("Protected filenames and ArcCode settings", "Noms de fichiers protégés et réglages ArcCode"),
      "deny",
    ],
    [t("Sensitive commands", "Commandes sensibles"), "sudo, rm, git push, git reset, curl…", "ask"],
    [
      t("Opaque or administrative MCP calls", "Appels MCP opaques ou administratifs"),
      t("Bulk execution and connector settings", "Exécution groupée et configuration des connecteurs"),
      "deny",
    ],
  ]
  if (db.internal) checks.pop()
  if (tab === "guards") {
    title(t("Built-in hooks", "Hooks intégrés"))
    for (const [name, hint, effect] of checks) {
      if (!matches(name, hint)) continue
      const line = row(name, hint, "◇")
      line.append(node("span", effect, effects()[effect] + " · " + t("Locked", "Verrouillé")))
      body.append(line)
    }
    body.append(
      paragraph(
        t(
          "Hooks check actions before tools run. This panel never runs arbitrary scripts. Agent and team restrictions still apply.",
          "Les hooks vérifient les actions avant chaque appel d’outil. Cet écran n’exécute aucun script libre. Les restrictions de l’agent et de l’équipe restent prioritaires.",
        ),
      ),
    )
    if (local && db.global.rules.length) {
      title(t("Inherited hooks · Read only", "Hooks hérités · Lecture seule"))
      for (const rule of db.global.rules) {
        if (!matches(label(rule.action), rule.action, rule.match)) continue
        const line = row(label(rule.action), rule.match || t("All resources", "Toutes les ressources"))
        line.append(node("span", rule.effect, effects()[rule.effect]))
        body.append(line)
      }
    }
    title(local ? t("Project hooks", "Hooks du projet") : t("My hooks", "Mes hooks"))
    for (const r of db.state.rules) {
      if (!matches(label(r.action), r.match)) continue
      const line = row(label(r.action), r.match || t("All resources", "Toutes les ressources"))
      line.append(
        node("span", r.effect, effects()[r.effect]),
        button(t("Remove", "Retirer"), () => save({ rules: db.state.rules.filter((i) => i !== r) }), "outline"),
      )
      body.append(line)
    }
    body.append(button(addRuleLabel(), newRule, "outline"))
    return
  }
  const info = row(
    t("Check an action", "Vérifier une action"),
    t(
      "Preview the local rules before the agent’s checks.",
      "Consulter la décision locale avant les contrôles de l’agent.",
    ),
    "◇",
  )
  info.className = "notice"
  info.append(button(t("Simulate", "Simuler"), simulate, "outline"))
  body.append(info)
  const choices = [...db.standard]
  for (const rule of [...(local ? db.global.rules : []), ...db.state.rules]) {
    if (!choices.some((c) => c.action === rule.action)) choices.push(rule)
  }
  for (const group of ["files", "mcp"]) {
    const entries = choices.filter(
      (i) => i.action.startsWith("mcp") === (group === "mcp") && matches(label(i.action), i.action),
    )
    if (!entries.length) continue
    title(group === "mcp" ? kinds().mcp : t("Files and commands", "Fichiers et commandes"))
    for (const item of entries) {
      const exact = (rule) => !rule.match && rule.action === item.action
      const applies = (rule) => exact(rule) || (!rule.match && rule.action === "mcp" && item.action.startsWith("mcp."))
      const inherited = local ? db.global.rules.filter(applies) : []
      const current = db.state.rules.filter(applies)
      const inheritedOrGroup = [...inherited, ...current.filter((rule) => !exact(rule))]
      const strongest = (rules) => {
        for (const effect of ["deny", "ask", "allow"]) {
          const rule = rules.find((r) => r.effect === effect)
          if (rule) return rule
        }
      }
      const limit = strongest(inheritedOrGroup)
      const active = strongest([...inherited, ...current])
      const managed = db.internal && group === "mcp" && !limit
      const origin = active
        ? inherited.includes(active)
          ? t("Inherited · All projects", "Héritée · Tous les projets")
          : local
            ? origins().project
            : t("Personal", "Personnelle")
        : managed
          ? t("Inherited · Organization", "Héritée · Organisation")
          : "ArcCode"
      const line = row(label(item.action), origin, group === "mcp" ? "⌘" : item.action === "shell" ? ">_" : "□")
      const labels = effects()
      if (limit?.effect === "deny" || limit?.effect === "ask") delete labels.allow
      if (limit?.effect === "deny") delete labels.ask
      const select = options(
        managed ? { engine: t("Organization policy", "Règle de l’organisation"), ...labels } : labels,
        active?.effect ?? (managed ? "engine" : item.effect),
        async (effect) => {
          const others = db.state.rules.filter((rule) => !exact(rule))
          const inherit = effect === "engine" || effect === limit?.effect
          await save({ rules: inherit ? others : [...others, { action: item.action, effect, match: "" }] })
        },
      )
      select.setAttribute("aria-label", label(item.action))
      select.className = select.value
      select.disabled = limit?.effect === "deny"
      line.append(select)
      body.append(line)
    }
  }
  body.append(
    paragraph(
      t(
        "Allow lets the agent continue its own checks. A stricter rule always wins.",
        "Autoriser laisse l’agent poursuivre ses contrôles. La règle la plus restrictive reste prioritaire.",
      ),
    ),
  )
}
function actionFields(resourceLabel) {
  const action = options({ ...actions(), custom: t("Specific MCP tool", "Outil MCP précis") }, "shell")
  action.setAttribute("aria-label", t("Action", "Action"))
  modal.append(action)
  const tool = field(t("Server.tool", "Serveur.outil"))
  tool.parentNode.hidden = true
  const resource = field(resourceLabel)
  action.onchange = () => {
    tool.parentNode.hidden = action.value !== "custom"
    resource.parentNode.hidden = action.value === "custom" || action.value.startsWith("mcp")
    if (resource.parentNode.hidden) resource.value = ""
  }
  return () => {
    if (action.value === "custom" && !/^[\w-]+\.[\w-]+$/.test(tool.value.trim())) throw Error("rule")
    return {
      action: action.value === "custom" ? "mcp." + tool.value.trim().toLowerCase() : action.value,
      match: resource.value.trim(),
    }
  }
}
function addRuleLabel() {
  return tab === "guards" ? t("Add a hook", "Ajouter un hook") : t("Add a rule", "Ajouter une règle")
}
function newRule() {
  sheet(addRuleLabel())
  const action = actionFields(
    t("Path or command contains (optional)", "Le chemin ou la commande contient (facultatif)"),
  )
  const effect = options(effects(), "ask")
  effect.setAttribute("aria-label", t("Decision", "Décision"))
  modal.append(effect)
  footer(t("Save", "Enregistrer"), async () => {
    const rule = { ...action(), effect: effect.value }
    const rest = db.state.rules.filter((r) => r.action !== rule.action || r.match !== rule.match)
    await save({ rules: [...rest, rule] })
  })
}
function simulate() {
  sheet(t("Check an action", "Vérifier une action"))
  const action = actionFields(t("Path or command", "Chemin ou commande"))
  const preview = paragraph("")
  modal.append(preview)
  footer(t("Simulate", "Simuler"), async () => {
    const selected = action()
    const decision = await call("simulate", { action: selected.action, value: selected.match })
    preview.className = decision.effect ?? ""
    if (!decision.effect) {
      preview.textContent = t(
        "Decided by your organization and the agent",
        "Décision de votre organisation et de l’agent",
      )
      return
    }
    preview.textContent =
      effects()[decision.effect] +
      " · " +
      origins()[decision.origin] +
      " · " +
      t("Local estimate only", "Estimation locale uniquement")
  })
}
function editor(key, heading) {
  title(heading)
  const input = node("textarea")
  input.setAttribute("aria-label", heading)
  input.value = db.state[key]
  body.append(
    input,
    button(t("Save", "Enregistrer"), () => save({ [key]: input.value }), "primary"),
  )
}
function memory() {
  if (db.internal) {
    const managed = node("div", "memory-managed")
    managed.append(
      node("strong", "", t("Memory managed by your organization", "Mémoire gérée par ton organisation")),
      paragraph(t("Saved memories aren’t listed in this panel.", "Ce panneau ne donne pas accès à la liste des souvenirs enregistrés.")),
    )
    body.append(
      paragraph(t("Arc can recall relevant project decisions when you ask a question.", "Arc peut reprendre les décisions utiles du projet quand tu poses une question.")),
      managed,
      node("h2", "", t("When Arc uses memory", "Quand Arc utilise la mémoire")),
      node("h3", "memory-topic", isProject() ? t("In this project", "Dans ce projet") : t("Across projects", "Tous les projets")),
      paragraph(isProject()
        ? t("Arc looks for decisions related to your request in the selected folder.", "Arc recherche les décisions liées à ta demande dans le dossier sélectionné.")
        : t("Arc looks for relevant decisions in the folder where you ask your question.", "Arc recherche les décisions utiles dans le dossier où tu poses ta question.")),
      node("h3", "memory-topic", t("In a temporary chat", "Dans un chat non conservé")),
      paragraph(t("Arc neither reads nor updates memory.", "Arc ne consulte pas la mémoire et n’y ajoute rien.")),
    )
    return
  }
  const line = row(
    t("Project notes", "Notes du projet"),
    t(
      "Saved locally on this Mac, separately for each folder. Conversation history stays separate.",
      "Sur ce Mac, chaque dossier conserve ses propres notes. L’historique des conversations reste séparé.",
    ),
    "◎",
  )
  const select = options(
    { yes: t("Enabled", "Activées"), no: t("Disabled", "Désactivées") },
    db.state.memory ? "yes" : "no",
    (v) => save({ memory: v === "yes" }),
  )
  select.disabled = local && !db.global.memory
  if (select.disabled) select.value = "no"
  select.setAttribute("aria-label", t("Project notes", "Notes du projet"))
  line.append(select)
  body.append(line)
  if (!isProject()) {
    body.append(
      paragraph(
        t(
          "Only share preferences suitable for every project. Choose a folder above to view its notes.",
          "Réservez cet espace aux préférences communes à tous les projets. Choisissez un dossier pour voir ses notes.",
        ),
      ),
    )
    editor("preferences", t("Shared preferences", "Préférences communes"))
    return
  }
  const list = node("div")
  const load = async () => {
    const notes = []
    let total = 0
    do {
      const reply = await call("notes", { offset: notes.length })
      total = reply.total
      if (!reply.items.length) break
      notes.push(...reply.items)
    } while (notes.length < total)
    return notes
  }
  body.append(
    button(
      t("View notes", "Afficher les notes"),
      async () => {
        const notes = await load()
        list.replaceChildren()
        if (!notes.length) list.append(paragraph(t("No saved notes.", "Aucune note enregistrée.")))
        for (const note of notes) list.append(node("div", "line", note))
      },
      "outline",
    ),
    button(
      t("Export…", "Exporter…"),
      async () => call("export", { notes: JSON.stringify(await load(), null, 2) }),
      "outline",
    ),
    list,
  )
}
document.addEventListener("keydown", (event) => {
  if (event.metaKey && event.key.toLowerCase() === "f" && !modal.open && !get("#filter").hidden) {
    event.preventDefault()
    search.focus()
    search.select()
  }
})
search.oninput = () => {
  draw()
}
run(async () => {
  const initial = await call("init")
  fr = initial.fr
  document.documentElement.lang = fr ? "fr" : "en"
  const browser = initial.page === "browser"
  local = !!initial.folder && (browser || initial.page !== "extensions")
  db = await loadSettings()
  const isBrowser = (item) => item.kind === "mcp" && item.name.toLowerCase() === "rocketwright"
  if (browser && local && !db.state.items.some(isBrowser) && db.global.items.some(isBrowser)) {
    local = false
    db = await call("list")
  }
  switchPage(browser ? "extensions" : initial.page)
  if (browser) {
    if (db.internal || (db.folder && db.state.items.some((i) => isBrowser(i) && i.source === "builtin:rocketwright")))
      await verifyBrowser()
  }
})
