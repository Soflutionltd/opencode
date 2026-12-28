// The page for Soflution: how many people use ArcCode, with what, and what breaks.
import { median } from "./sums.js";

const PROVIDERS = {
  anthropic: "Anthropic", openai: "OpenAI", google: "Google", openrouter: "OpenRouter", local: "Modèles locaux", other: "Autres",
  xai: "xAI", mistral: "Mistral", deepseek: "DeepSeek", groq: "Groq", opencode: "OpenCode", "github-copilot": "GitHub Copilot",
  "amazon-bedrock": "Amazon Bedrock", "google-vertex": "Google Vertex", azure: "Azure",
};
const KINDS = {
  authentication: "Connexion au fournisseur refusée", rate_limit: "Trop de demandes au fournisseur", quota_exceeded: "Quota du fournisseur atteint",
  context_overflow: "Conversation trop longue pour le modèle", content_filter: "Réponse bloquée par le fournisseur", invalid_request: "Demande refusée par le fournisseur",
  timeout: "Fournisseur trop lent", network: "Pas de connexion au fournisseur", provider: "Erreur du fournisseur", internal: "Erreur d’ArcCode",
  "extension.account": "Connexion expirée", "extension.limit": "Trop de demandes", "extension.argument": "Demande mal formée par le modèle", "extension.slow": "Extension trop lente",
  "extension.offline": "Extension injoignable", "extension.missing": "Élément introuvable", "extension.tool": "Échec de l’outil",
};
const TABS = [["", "Vue d’ensemble"], ["echecs", "Échecs"], ["extensions", "Extensions"], ["versions", "Versions"]];

const safe = (own) => String(own).replace(/[&<>"']/g, (one) => `&#${one.charCodeAt(0)};`);
const number = (own, digits = 0) => new Intl.NumberFormat("fr-FR", { maximumFractionDigits: digits }).format(own);
const share = (own, all) => (all === 0 ? "–" : `${number((own / all) * 100, 1)} %`);
const date = (own) => new Date(`${own}T12:00:00Z`).toLocaleDateString("fr-FR", { day: "numeric", month: "short" });
const newest = (a, b) => b.localeCompare(a, "en", { numeric: true });

const STYLE = `*{box-sizing:border-box;margin:0}body{background:#fff;color:#1c1c1e;font:14px/20px -apple-system,"Inter",system-ui,sans-serif;-webkit-font-smoothing:antialiased}
main{max-width:1180px;margin:0 auto;padding:32px 24px 64px}header{display:flex;flex-wrap:wrap;align-items:center;gap:6px;margin-bottom:24px}h1{font-size:20px;line-height:28px;margin-right:16px;letter-spacing:-.01em}
a{color:inherit;text-decoration:none}nav{display:flex;gap:4px;flex-wrap:wrap}nav a{padding:6px 12px;border-radius:8px;color:#5f5f64;font-weight:500}nav a:hover{background:#f4f4f5}nav [aria-current]{background:#ececee;color:#1c1c1e}
nav.days{margin-left:auto}nav.days a{border:1px solid #e0e0e3;border-radius:16px}nav.days [aria-current]{background:#1c1c1e;border-color:#1c1c1e;color:#fff}a:focus-visible,button:focus-visible,input:focus-visible{outline:2px solid #2f5bea;outline-offset:2px}
.nums{display:grid;grid-template-columns:repeat(4,1fr);border:1px solid #e6e6e9;border-radius:12px;margin-bottom:18px}.nums div{padding:16px 18px;border-left:1px solid #f0f0f2}.nums div:first-child{border:0}.nums span{display:block;color:#6e6e73}.nums b{display:block;font-size:24px;line-height:32px;letter-spacing:-.02em;font-variant-numeric:tabular-nums}
.two{display:grid;grid-template-columns:1.25fr 1fr;gap:18px;margin-bottom:18px}section{border:1px solid #e6e6e9;border-radius:12px;padding:16px 18px;min-width:0;overflow-x:auto}.whole{margin-bottom:18px}h2{font-size:14px;line-height:20px;margin-bottom:12px;font-weight:600}
table{width:100%;border-collapse:collapse}td,th{padding:9px 0 9px 14px;text-align:right;border-top:1px solid #f0f0f2;font-weight:400;font-variant-numeric:tabular-nums;white-space:nowrap}th{border:0;color:#6e6e73;padding-top:0}td:first-child,th:first-child{text-align:left;padding-left:0;white-space:normal}td:first-child{font-weight:550}td small{display:block;font-size:13px;color:#6e6e73;font-weight:400}
.bar{display:grid;grid-template-columns:minmax(90px,150px) 1fr 60px;gap:12px;align-items:center;padding:7px 0}.bar i{display:block;height:10px;border-radius:5px;background:#a9bdf3;min-width:2px}.bar em{font-style:normal;text-align:right;font-variant-numeric:tabular-nums;color:#48484a}
.good{color:#1d7f4c}.bad{color:#b3261e;font-weight:600}.none{color:#6e6e73}svg{display:block;width:100%}svg text{fill:#6e6e73;font-size:12px}footer{color:#6e6e73;margin-top:18px}
form{max-width:340px;margin:18vh auto 0;padding:28px;border:1px solid #e0e0e3;border-radius:16px;display:grid;gap:14px}label{display:grid;gap:6px;font-weight:500}input{height:38px;border:1px solid #c9c9ce;border-radius:8px;padding:0 11px;font:inherit}button{height:38px;border:0;border-radius:8px;background:#1c1c1e;color:#fff;font:600 14px/20px inherit;font-family:inherit;cursor:pointer}[role=alert]{color:#b3261e}
@media(max-width:820px){.nums{grid-template-columns:1fr 1fr}.nums div:nth-child(3){border-left:0}.nums div:nth-child(n+3){border-top:1px solid #f0f0f2}.two{grid-template-columns:1fr}nav.days{margin-left:0}}`;

const whole = (title, body) => `<!doctype html><html lang="fr"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>${title}</title><style>${STYLE}</style><body>${body}</html>`;

export const signIn = (wrong) =>
  whole("ArcCode : statistiques", `<form method="post" action="/"><h1>Statistiques d’ArcCode</h1><label>Mot de passe<input type="password" name="password" autocomplete="current-password" required autofocus></label>${wrong ? `<p role="alert">${wrong}</p>` : ""}<button>Ouvrir</button></form>`);

const none = (text = "Rien à montrer sur cette période.") => `<p class="none">${text}</p>`;
const table = (heads, rows) => (rows.length === 0 ? none() : `<table><tr>${heads.map((own) => `<th scope="col">${own}`).join("")}</tr>${rows.map((row) => `<tr>${row.map((own) => `<td>${own}`).join("")}</tr>`).join("")}</table>`);
const box = (title, body, name = "") => `<section class="${name}"><h2>${title}</h2>${body}</section>`;

function bars(rows) {
  const all = rows.reduce((sum, own) => sum + own[1], 0);
  const most = Math.max(...rows.map((own) => own[1]), 1);
  if (all === 0) return none();
  return rows.map(([name, own]) => `<div class="bar"><span>${safe(name)}</span><i style="width:${((own / most) * 100).toFixed(1)}%"></i><em>${share(own, all)}</em></div>`).join("");
}

/** For as much use: more people alone do not make a failure worse. */
function evolution({ count, before, now, then_: then }) {
  if (before === 0) return '<span class="none">nouveau</span>';
  const change = Math.round((count / now / (before / then) - 1) * 100);
  if (Math.abs(change) < 10) return "stable";
  return change > 0 ? `<span class="bad">+${number(change)} %</span>` : `<span class="good">−${number(-change)} %</span>`;
}

const failures = (rows) =>
  table(["Cause", "Personnes touchées", "Échecs", "Vu depuis la version", "Évolution"], rows.map((own) => [
    `${safe(KINDS[own.kind] ?? own.kind)}<small>${safe(own.kind.startsWith("extension.") ? own.who : (PROVIDERS[own.who] ?? own.who))}</small>`,
    number(own.people), number(own.count), safe(own.versions.split(" ").sort(newest).at(-1)), evolution(own),
  ]));

const extensions = (rows) =>
  table(["Extension", "Personnes", "Appels", "Échecs"], rows.map((own) => {
    const part = own.calls === 0 ? 0 : own.failures / own.calls;
    return [`${safe(own.name)}${own.kind === "skill" ? "<small>Skill</small>" : ""}`, number(own.people), number(own.calls), `<span class="${part > 0.05 ? "bad" : ""}">${share(own.failures, own.calls)}</span>`];
  }));

const versions = (rows) => bars([...rows].sort((a, b) => newest(a.version, b.version)).slice(0, 12).map((own) => [own.version, own.people]));

function curve(rows, from, to) {
  const known = new Map(rows.map((own) => [own.day, own.people]));
  const days = [];
  for (let at = Date.parse(from); at <= Date.parse(to); at += 86_400_000) days.push(new Date(at).toISOString().slice(0, 10));
  const counts = days.map((own) => known.get(own) ?? 0);
  const top = Math.max(...counts, 1);
  const x = (at) => (days.length === 1 ? 350 : 6 + (at / (days.length - 1)) * 698).toFixed(1);
  const y = (own) => (150 - (own / top) * 126).toFixed(1);
  const line = counts.map((own, at) => `${at === 0 ? "M" : "L"}${x(at)} ${y(own)}`).join("");
  return `<svg viewBox="0 0 710 178" role="img" aria-label="De ${number(counts[0])} à ${number(counts.at(-1))} utilisateurs par jour, ${number(top)} au plus"><path d="M0 24H710M0 87H710M0 150H710" stroke="#f0f0f2"/><path d="${line}L704 150L6 150Z" fill="#2f5bea12"/><path d="${line}" fill="none" stroke="#2f5bea" stroke-width="2.2" stroke-linejoin="round"/><text x="0" y="16">${number(top)}</text><text x="0" y="172">${date(from)}</text><text x="710" y="172" text-anchor="end">${date(to)}</text></svg>`;
}

function overview(days, { from, to, found }) {
  const [daily, [fresh], [week], [replies], waits, providers, broken, used, installed] = found;
  const average = daily.reduce((sum, own) => sum + own.people, 0) / days;
  const counts = Array(9).fill(0);
  for (const own of waits) counts[own.at] = own.count;
  const wait = median(counts);
  const ended = replies.finished + replies.failed;
  const kpi = (title, value, more) => `<div><span>${title}</span><b>${value}</b><span>${more}</span></div>`;
  return `<div class="nums">${kpi("Utilisateurs par jour", number(average, average < 10 ? 1 : 0), "en moyenne")}${kpi("Nouveaux", number(fresh.people), week.people === 0 ? "pas encore de recul de 7 jours" : `dont ${share(week.back, week.people)} revenus après 7 jours`)}${kpi("Réponses terminées", share(replies.finished, ended), `sur ${number(ended)}`)}${kpi("Attente avant le premier mot", wait === null ? "–" : `${number(wait, 1)} s`, "médiane, par appel au modèle")}</div>
<div class="two">${box("Utilisateurs par jour", curve(daily, from, to))}${box("Réponses par fournisseur", bars(providers.map((own) => [PROVIDERS[own.name] ?? own.name, own.count])))}</div>
${box("Ce qui casse le plus", failures(broken), "whole")}
<div class="two">${box("Extensions publiques les plus utilisées", extensions(used))}${box("Versions installées", versions(installed))}</div>`;
}

export function page(tab, days, sums) {
  const link = (own, name, target) => `<a href="/?${target}"${own ? ' aria-current="page"' : ""}>${name}</a>`;
  const { found } = sums;
  const body = {
    "": () => overview(days, sums),
    echecs: () => box("Ce qui casse, par personnes touchées", failures(found[0])),
    extensions: () => box("Extensions publiques", extensions(found[0])),
    versions: () => `<div class="two">${box("Versions installées", versions(found[0]))}${box("Systèmes", bars(found[1].map((own) => [own.name, own.people])))}</div>${box("Modèles", table(["Modèle", "Personnes", "Appels"], found[2].map((own) => [`${safe(own.model === "other" ? "Autres modèles" : own.model)}<small>${safe(PROVIDERS[own.provider] ?? own.provider)}</small>`, number(own.people), number(own.calls)])))}`,
  }[tab]();
  return whole("ArcCode : statistiques", `<main><header><h1>ArcCode</h1><nav aria-label="Pages">${TABS.map(([own, name]) => link(own === tab, name, `page=${own}&jours=${days}`)).join("")}</nav><nav class="days" aria-label="Période">${[7, 30, 90].map((own) => link(own === days, `${own} jours`, `page=${tab}&jours=${own}`)).join("")}</nav></header>${body}<footer>Seulement les personnes qui ont accepté. Une journée arrive le lendemain.</footer></main>`);
}
