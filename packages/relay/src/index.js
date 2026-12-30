// Brings a phone and its Mac together when they are not on the same network. It copies bytes
// between them and cannot read them: what goes through is the TLS 1.3 connection of the phone to
// the Mac, whose certificate the phone knows from the code it scanned. Nothing is kept or logged.
//
// A room is named after the digest of a secret only the Mac has, so nobody else can take its
// place. The phone learns the name of the room from the code.
import { DurableObject } from "cloudflare:workers";

const PHONES = 16;
const NAME = /^[A-Za-z0-9_-]{43}$/;
const LINK = /^[0-9a-f-]{36}$/;
const APP = "com.soflution.arccode";
/** Notifications a Mac may ask for in an hour, and changes on lock screens. */
const HOURLY = { told: 120, shown: 900 };
/** All the relay learns of what a lock screen follows. Its line is sealed for the phone. */
const PHASES = ["working", "approval", "question", "done"];
/** A lock screen says it has no news after this, in seconds. */
const OLD = 20 * 60;

/** All a notification can say. */
const SENTENCES = {
  approval: { en: "An agent asks for your approval", fr: "Un agent demande votre accord" },
  question: { en: "An agent asks you a question", fr: "Un agent vous pose une question" },
  done: { en: "An agent has finished", fr: "Un agent a terminé" },
};

const base64 = (bytes) =>
  btoa(String.fromCharCode(...new Uint8Array(bytes)))
    .replaceAll("+", "-")
    .replaceAll("/", "_")
    .replaceAll("=", "");

const text = (value) => new TextEncoder().encode(value);

/** What a connection is: `{kind: "home"}` for the one the Mac keeps, else one end of a link. */
const attached = (socket) => socket.deserializeAttachment();

function refuse(status, said) {
  return new Response(said, { status, headers: { "cache-control": "no-store" } });
}

function end(socket, code, reason) {
  try {
    socket.close(code, reason);
  } catch {
    // It is closed already.
  }
}

export class Room extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    // Answered without waking the room.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  accept(attachment, tag) {
    const [client, server] = Object.values(new WebSocketPair());
    this.ctx.acceptWebSocket(server, [tag]);
    server.serializeAttachment(attachment);
    return new Response(null, { status: 101, webSocket: client });
  }

  async fetch(request) {
    const [, kind, link] = new URL(request.url).pathname.split("/");
    if (kind === "phone") {
      const home = this.ctx.getWebSockets("home").at(-1);
      if (!home) return refuse(503, "The Mac is not here");
      if (this.ctx.getWebSockets().length > PHONES * 2) return refuse(429, "Too many connections");
      const id = crypto.randomUUID();
      const answer = this.accept({ kind, link: id }, `phone:${id}`);
      home.send(JSON.stringify({ open: id }));
      return answer;
    }
    if (link === undefined) {
      const before = this.ctx.getWebSockets("home");
      const answer = this.accept({ kind: "home" }, "home");
      for (const socket of before) end(socket, 4000, "Replaced");
      return answer;
    }
    const phone = this.ctx.getWebSockets(`phone:${link}`)[0];
    if (!phone || this.ctx.getWebSockets(`mac:${link}`).length > 0) return refuse(404, "This phone left");
    const answer = this.accept({ kind: "mac", link }, `mac:${link}`);
    // The phone says nothing before this.
    phone.send("ready");
    return answer;
  }

  /** What proves to Apple who sends. One room makes it for all: Apple refuses many in an hour. */
  async proof() {
    const now = Math.floor(Date.now() / 1000);
    if (this.made && now - this.made.at < 45 * 60) return this.made.proof;
    const pem = this.env.APNS_KEY.replace(/-----[^-]+-----|\s/g, "");
    const bytes = Uint8Array.from(atob(pem), (own) => own.charCodeAt(0));
    const kind = { name: "ECDSA", namedCurve: "P-256" };
    const key = await crypto.subtle.importKey("pkcs8", bytes, kind, false, ["sign"]);
    const head = base64(text(JSON.stringify({ alg: "ES256", kid: this.env.APNS_KEY_ID })));
    const body = base64(text(JSON.stringify({ iss: this.env.APNS_TEAM_ID, iat: now })));
    const signed = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, text(`${head}.${body}`));
    this.made = { at: now, proof: `${head}.${body}.${base64(signed)}` };
    return this.made.proof;
  }

  /** Whether one more may leave in this hour. `kind` is a key of `HOURLY`. */
  allowed(kind) {
    const hour = Math.floor(Date.now() / 3_600_000);
    const known = this.ctx.storage.kv.get(kind);
    const count = known?.hour === hour ? known.count + 1 : 1;
    if (count > HOURLY[kind]) return false;
    this.ctx.storage.kv.put(kind, { hour, count });
    return true;
  }

  other({ kind, link }) {
    if (link === undefined) return undefined;
    return this.ctx.getWebSockets(`${kind === "phone" ? "mac" : "phone"}:${link}`)[0];
  }

  webSocketMessage(socket, message) {
    if (typeof message === "string") return;
    const other = this.other(attached(socket));
    if (other) other.send(message);
    else end(socket, 1001, "Nobody is there");
  }

  webSocketClose(socket) {
    const other = this.other(attached(socket));
    if (other) end(other, 1000, "The other side left");
    end(socket, 1000, "");
  }

  webSocketError(socket) {
    this.webSocketClose(socket);
  }
}

/** Has Apple deliver, and says whether it still knows the phone. */
async function deliver(env, asked, headers, body) {
  const server = asked.sandbox === true ? "api.sandbox.push.apple.com" : "api.push.apple.com";
  const answer = await fetch(`https://${server}/3/device/${asked.token}`, {
    method: "POST",
    headers: { authorization: `bearer ${await env.ROOM.get(env.ROOM.idFromName("apple")).proof()}`, ...headers },
    body: JSON.stringify(body),
  });
  if (answer.ok) return refuse(200, "");
  const why = (await answer.json().catch(() => null))?.reason;
  const gone = answer.status === 410 || ["BadDeviceToken", "DeviceTokenNotForTopic", "ExpiredToken"].includes(why);
  return refuse(gone ? 410 : 502, why ?? "");
}

async function show(asked, env, room) {
  const { live, state, token } = asked;
  const good =
    (live === "update" || live === "end") &&
    PHASES.includes(state?.phase) &&
    typeof state.line === "string" &&
    /^[A-Za-z0-9+/]{1,2000}={0,2}$/.test(state.line) &&
    typeof token === "string" &&
    /^[0-9a-f]{32,512}$/i.test(token);
  if (!good) return refuse(400, "");
  if (!(await room.allowed("shown"))) return refuse(429, "Too many changes");
  const now = Math.floor(Date.now() / 1000);
  const aps = { timestamp: now, event: live, "content-state": { phase: state.phase, line: state.line } };
  if (live === "end") aps["dismissal-date"] = now + Math.min(Number(asked.stays) || 0, 4 * 3600);
  else aps["stale-date"] = now + OLD;
  const headers = {
    "apns-topic": `${APP}.push-type.liveactivity`,
    "apns-push-type": "liveactivity",
    "apns-priority": asked.urgent === true ? "10" : "5",
    "apns-expiration": String(now + OLD),
  };
  return deliver(env, asked, headers, { aps });
}

async function notify(request, env, room) {
  const asked = await request.json().catch(() => null);
  if (asked?.live !== undefined) return show(asked, env, room);
  const sentence = Object.hasOwn(SENTENCES, asked?.sentence) && SENTENCES[asked.sentence];
  const good =
    sentence &&
    /^[0-9a-f]{32,256}$/i.test(asked.token) &&
    typeof asked.session === "string" &&
    asked.session.length < 100;
  if (!good) return refuse(400, "");
  if (!(await room.allowed("told"))) return refuse(429, "Too many notifications");
  const headers = {
    "apns-topic": APP,
    "apns-push-type": "alert",
    "apns-expiration": String(Math.floor(Date.now() / 1000) + 6 * 3600),
  };
  return deliver(env, asked, headers, {
    aps: { alert: { body: asked.language === "fr" ? sentence.fr : sentence.en }, sound: "default", "thread-id": asked.session },
    session: asked.session,
  });
}

export default {
  async fetch(request, env) {
    const [, kind, given, more] = new URL(request.url).pathname.split("/");
    const push = kind === "push" && given === undefined && request.method === "POST";
    const live = request.headers.get("upgrade")?.toLowerCase() === "websocket";
    if (!push && !live) return refuse(426, "ArcCode relay");
    if (more !== undefined) return refuse(404, "");
    let name;
    if (push || (kind === "mac" && (given === undefined || LINK.test(given)))) {
      const secret = request.headers.get("authorization")?.replace(/^Bearer /, "") ?? "";
      if (!NAME.test(secret)) return refuse(401, "");
      name = base64(await crypto.subtle.digest("SHA-256", text(secret)));
    } else if (kind === "phone" && NAME.test(given ?? "")) {
      name = given;
    } else return refuse(404, "");
    const room = env.ROOM.get(env.ROOM.idFromName(name));
    return push ? notify(request, env, room) : room.fetch(request);
  },
};
