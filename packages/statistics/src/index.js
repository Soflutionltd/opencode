// Receives the anonymous daily reports of ArcCode, sent only by who agreed to it, and shows their
// sums to Soflution. A report holds no name, address or word of a conversation, and what does not
// look like one is refused. The network address of the sender is used to slow floods down, never kept.
import { page, signIn } from "./page.js";
import { sums } from "./sums.js";

const NAME = /^[A-Za-z0-9_-]{43}$/;
const DAY = /^20\d\d-[01]\d-[0-3]\d$/;
const VERSION = /^\d{1,4}\.\d{1,4}\.\d{1,5}$/;
const PLAIN = /^[\w .:/@+()&'-]{1,80}$/u;
const LONGEST = 32 * 1024;
const RANGES = 9;
/** Days a report is kept. */
const KEPT = 400;
const SESSION = 12 * 3600;

const encode = (value) => new TextEncoder().encode(value);
const hex = (bytes) => [...new Uint8Array(bytes)].map((own) => own.toString(16).padStart(2, "0")).join("");
const digest = async (value) => hex(await crypto.subtle.digest("SHA-256", encode(value)));

const HEADERS = {
  "cache-control": "no-store",
  "x-frame-options": "DENY",
  "x-content-type-options": "nosniff",
  "referrer-policy": "strict-origin-when-cross-origin",
  "permissions-policy": "camera=(), microphone=(), geolocation=()",
  "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
  "strict-transport-security": "max-age=31536000",
  "x-robots-tag": "noindex",
};

const answer = (status, body = null, more = {}) => new Response(body, { status, headers: { ...HEADERS, ...more } });
const html = (status, body, more) => answer(status, body, { "content-type": "text/html; charset=utf-8", ...more });

const count = (own) => Number.isSafeInteger(own) && own >= 0 && own < 1e6;
const plain = (own) => typeof own === "string" && PLAIN.test(own);
const only = (own, keys) => own !== null && typeof own === "object" && !Array.isArray(own) && Object.keys(own).every((key) => keys.includes(key));
const list = (own, most, good) => Array.isArray(own) && own.length <= most && own.every(good);
const ranges = (own) => Array.isArray(own) && own.length === RANGES && own.every(count);
const day = (at) => new Date(at).toISOString().slice(0, 10);

/** Whether it is a report, and nothing else. */
export function valid(own) {
  const now = Date.now();
  return (
    only(own, ["format", "day", "system", "version", "replies", "models", "failures", "extensions"]) &&
    own.format === 1 &&
    DAY.test(own.day) &&
    own.day >= day(now - 10 * 86_400_000) &&
    own.day <= day(now + 86_400_000) &&
    VERSION.test(own.version) &&
    plain(own.system) &&
    only(own.replies, ["finished", "failed", "stopped"]) &&
    [own.replies.finished, own.replies.failed, own.replies.stopped].every(count) &&
    list(own.models, 100, (row) =>
      only(row, ["provider", "model", "replies", "calls", "waits", "lasts"]) &&
      plain(row.provider) && plain(row.model) && count(row.replies) && count(row.calls) && ranges(row.waits) && ranges(row.lasts)) &&
    list(own.failures, 100, (row) =>
      only(row, ["provider", "kind", "count"]) && plain(row.provider) && plain(row.kind) && count(row.count)) &&
    list(own.extensions, 200, (row) =>
      only(row, ["kind", "name", "calls", "failures", "reasons"]) &&
      (row.kind === "mcp" || row.kind === "skill") &&
      typeof row.name === "string" && row.name.length > 0 && row.name.length <= 120 &&
      count(row.calls) && count(row.failures) &&
      only(row.reasons, ["account", "limit", "argument", "slow", "offline", "missing", "tool"]) &&
      Object.values(row.reasons).every(count))
  );
}

async function report(request, env) {
  const { success } = await env.REPORTS.limit({ key: request.headers.get("cf-connecting-ip") ?? "" });
  if (!success) return answer(429);
  const name = request.headers.get("authorization")?.replace(/^Bearer /, "") ?? "";
  if (!NAME.test(name)) return answer(401);
  const mac = await digest(name);
  if (request.method === "DELETE") {
    await env.DB.batch([
      env.DB.prepare("DELETE FROM report WHERE mac=?").bind(mac),
      env.DB.prepare("DELETE FROM mac WHERE mac=?").bind(mac),
    ]);
    return answer(204);
  }
  if (request.method !== "POST") return answer(405);
  if (Number(request.headers.get("content-length") ?? LONGEST + 1) > LONGEST) return answer(400);
  const text = await request.text();
  if (text.length > LONGEST) return answer(400);
  let own = null;
  try {
    own = JSON.parse(text);
  } catch {
    return answer(400);
  }
  if (!valid(own)) return answer(400);
  const { day: when, version, ...body } = own;
  await env.DB.batch([
    // Sent again when the answer was lost: it replaces itself.
    env.DB.prepare("INSERT OR REPLACE INTO report(mac,day,version,body) VALUES(?,?,?,?)").bind(mac, when, version, JSON.stringify(body)),
    env.DB.prepare("INSERT INTO mac(mac,first) VALUES(?1,?2) ON CONFLICT(mac) DO UPDATE SET first=min(first,?2)").bind(mac, when),
  ]);
  return answer(204);
}

async function signed(value, env) {
  const key = await crypto.subtle.importKey("raw", encode(env.PASSWORD), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return hex(await crypto.subtle.sign("HMAC", key, encode(value)));
}

async function same(one, other) {
  const [a, b] = await Promise.all([one, other].map((own) => crypto.subtle.digest("SHA-256", encode(own))));
  return crypto.subtle.timingSafeEqual(a, b);
}

async function known(request, env) {
  const cookie = request.headers.get("cookie")?.match(/(?:^|; )__Host-session=(\d+)\.([0-9a-f]{64})/);
  if (!cookie || Number(cookie[1]) < Date.now() / 1000) return false;
  return same(cookie[2], await signed(cookie[1], env));
}

async function enter(request, env) {
  const { success } = await env.SIGN_INS.limit({ key: request.headers.get("cf-connecting-ip") ?? "" });
  if (!success) return html(429, signIn("Trop d’essais. Attendez une minute."));
  const origin = request.headers.get("origin");
  if (origin !== null && origin !== new URL(request.url).origin) return answer(403);
  const form = await request.formData().catch(() => null);
  const given = form?.get("password");
  if (typeof given !== "string" || !(await same(given, env.PASSWORD))) return html(401, signIn("Ce mot de passe n’est pas le bon."));
  const until = String(Math.floor(Date.now() / 1000) + SESSION);
  const session = `__Host-session=${until}.${await signed(until, env)}`;
  return answer(303, null, { location: "/", "set-cookie": `${session}; Path=/; Max-Age=${SESSION}; HttpOnly; Secure; SameSite=Strict` });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === "/report") return report(request, env);
    if (url.pathname !== "/") return answer(404);
    if (!env.PASSWORD) return answer(503);
    if (request.method === "POST") return enter(request, env);
    if (request.method !== "GET") return answer(405);
    if (!(await known(request, env))) return html(200, signIn());
    const days = [7, 30, 90].find((own) => String(own) === url.searchParams.get("jours")) ?? 30;
    const tab = ["echecs", "extensions", "versions"].find((own) => own === url.searchParams.get("page")) ?? "";
    return html(200, page(tab, days, await sums(env.DB, tab, days)));
  },
  async scheduled(_, env) {
    const old = day(Date.now() - KEPT * 86_400_000);
    await env.DB.batch([
      env.DB.prepare("DELETE FROM report WHERE day<?").bind(old),
      env.DB.prepare("DELETE FROM mac WHERE first<?1 AND NOT EXISTS (SELECT 1 FROM report WHERE report.mac=mac.mac)").bind(old),
    ]);
  },
};
