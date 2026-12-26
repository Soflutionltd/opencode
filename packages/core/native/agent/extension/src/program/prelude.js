// The globals of a program that are not part of the language itself, and the way values leave it.
// Behaves as the main server's Code Mode does. Everything outside goes through `native`.
(function (native) {
  "use strict";
  const global = globalThis;
  const define = (target, name, value) =>
    Object.defineProperty(target, name, { value, writable: true, configurable: true, enumerable: false });

  const kinds = new WeakMap();
  const refusal = (kind, message, suggestions, Type = Error) => {
    const error = new Type(message);
    kinds.set(error, { kind, suggestions });
    return error;
  };

  // Text and bytes.
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const encode64 = (bytes, url, bare) => {
    const letters = url ? alphabet.replace("+/", "-_") : alphabet;
    const parts = [];
    for (let i = 0; i < bytes.length; i += 3) {
      const left = bytes.length - i;
      const value = (bytes[i] << 16) | ((bytes[i + 1] ?? 0) << 8) | (bytes[i + 2] ?? 0);
      parts.push(letters[value >> 18], letters[(value >> 12) & 63]);
      parts.push(left > 1 ? letters[(value >> 6) & 63] : bare ? "" : "=");
      parts.push(left > 2 ? letters[value & 63] : bare ? "" : "=");
    }
    return parts.join("");
  };
  const decode64 = (text, wrong) => {
    const clean = String(text).replace(/[\t\n\f\r ]/g, "").replace(/-/g, "+").replace(/_/g, "/").replace(/={1,2}$/, "");
    if (clean.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(clean)) throw wrong();
    const bytes = new Uint8Array(Math.floor((clean.length * 3) / 4));
    for (let i = 0, at = 0; i < clean.length; i += 4) {
      let value = 0;
      for (let j = 0; j < 4; j++) value = (value << 6) | (i + j < clean.length ? alphabet.indexOf(clean[i + j]) : 0);
      for (let shift = 16; shift >= 0 && at < bytes.length; shift -= 8) bytes[at++] = (value >> shift) & 255;
    }
    return bytes;
  };
  const view = (value) => {
    if (value === undefined) return new Uint8Array();
    if (value instanceof ArrayBuffer) return new Uint8Array(value);
    if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    throw new TypeError("Expected an ArrayBuffer or a typed array.");
  };
  const utf8 = (text) => decode64(native.encode(String(text)), Error);
  const read8 = (bytes, strict) => native.decode(encode64(view(bytes)), strict === true);
  class TextEncoder {
    get encoding() {
      return "utf-8";
    }
    encode(text = "") {
      return utf8(text);
    }
  }
  class TextDecoder {
    #fatal;
    constructor(label = "utf-8", options = {}) {
      if (!/^(?:utf-?8|unicode-1-1-utf-8)$/i.test(String(label).trim()))
        throw new RangeError(`TextDecoder supports only utf-8, received '${label}'.`);
      this.#fatal = options.fatal === true;
    }
    get encoding() {
      return "utf-8";
    }
    decode(bytes) {
      const text = read8(bytes, this.#fatal);
      if (text === undefined) throw new TypeError("The encoded data was not valid utf-8.");
      return text;
    }
  }
  const invalid = () => new TypeError("The string contains invalid characters.");
  const binary = (text) =>
    Uint8Array.from(String(text), (letter) => {
      if (letter.length > 1 || letter.charCodeAt(0) > 255) throw invalid();
      return letter.charCodeAt(0);
    });
  const letters = (bytes) => Array.from(bytes, (byte) => String.fromCharCode(byte)).join("");
  define(Uint8Array.prototype, "toBase64", function toBase64(options = {}) {
    return encode64(this, options.alphabet === "base64url", options.omitPadding === true);
  });
  define(Uint8Array.prototype, "toHex", function toHex() {
    return Array.from(this, (byte) => byte.toString(16).padStart(2, "0")).join("");
  });
  define(Uint8Array, "fromBase64", function fromBase64(text) {
    return decode64(text, () => new SyntaxError("Invalid base64 string."));
  });
  define(Uint8Array, "fromHex", function fromHex(text) {
    if (text.length % 2 || /[^0-9a-f]/i.test(text)) throw new SyntaxError("Invalid hex string.");
    return Uint8Array.from({ length: text.length / 2 }, (_, i) => parseInt(text.slice(i * 2, i * 2 + 2), 16));
  });
  const bytesOf = (value, encoding = "utf8") => {
    if (typeof value !== "string") return value instanceof ArrayBuffer ? new Uint8Array(value) : Uint8Array.from(value);
    if (/^base64(?:url)?$/.test(encoding)) return decode64(value, invalid);
    if (encoding === "hex") return Uint8Array.fromHex(value);
    if (/^(?:latin1|binary|ascii)$/.test(encoding)) return Uint8Array.from(value, (letter) => letter.charCodeAt(0) & 255);
    return utf8(value);
  };
  class Buffer extends Uint8Array {
    static from(value, encoding) {
      const bytes = bytesOf(value, encoding);
      const made = new Buffer(bytes.length);
      made.set(bytes);
      return made;
    }
    static alloc(size) {
      return new Buffer(size);
    }
    static concat(list) {
      const made = new Buffer(list.reduce((size, item) => size + item.length, 0));
      list.reduce((at, item) => (made.set(item, at), at + item.length), 0);
      return made;
    }
    static isBuffer(value) {
      return value instanceof Buffer;
    }
    static byteLength(value, encoding) {
      return bytesOf(value, encoding).length;
    }
    toString(encoding = "utf8") {
      if (encoding === "base64") return encode64(this);
      if (encoding === "base64url") return encode64(this, true, true);
      if (encoding === "hex") return this.toHex();
      if (/^(?:latin1|binary|ascii)$/.test(encoding)) return letters(this);
      return read8(this);
    }
    toJSON() {
      return { type: "Buffer", data: Array.from(this) };
    }
  }

  // Addresses.
  const pairs = (text) =>
    text.split("&").flatMap((part) => {
      if (part === "") return [];
      const at = part.indexOf("=");
      const words = at < 0 ? [part, ""] : [part.slice(0, at), part.slice(at + 1)];
      return [words.map((word) => native.unescape(word.replace(/\+/g, " ")))];
    });
  const escaped = (text) =>
    encodeURIComponent(String(text).toWellFormed())
      .replace(/%20/g, "+")
      .replace(/[!'()~]/g, (letter) => `%${letter.charCodeAt(0).toString(16).toUpperCase()}`);
  const entriesOf = (from) => {
    if (typeof from[Symbol.iterator] === "function")
      return Array.from(from, ([name, value]) => [String(name), String(value)]);
    return Object.entries(from).map(([name, value]) => [name, String(value)]);
  };
  const listed = (Type) => {
    define(Type.prototype, "forEach", function forEach(visit, self) {
      for (const [name, value] of this) visit.call(self, value, name, this);
    });
    define(Type.prototype, "keys", function* keys() {
      for (const [name] of this) yield name;
    });
    define(Type.prototype, "values", function* values() {
      for (const [, value] of this) yield value;
    });
    define(Type.prototype, Symbol.iterator, Type.prototype.entries);
  };
  class URLSearchParams {
    #list;
    #changed;
    constructor(from = "", changed) {
      this.#changed = typeof changed === "function" ? changed : () => {};
      if (typeof from === "object" && from !== null) this.#list = entriesOf(from);
      else this.#list = pairs(String(from).replace(/^\?/, ""));
    }
    get size() {
      return this.#list.length;
    }
    append(name, value) {
      this.#list.push([String(name), String(value)]);
      this.#changed(this);
    }
    delete(name, value) {
      this.#list = this.#list.filter((item) => item[0] !== String(name) || (value !== undefined && item[1] !== String(value)));
      this.#changed(this);
    }
    get(name) {
      return this.#list.find((item) => item[0] === String(name))?.[1] ?? null;
    }
    getAll(name) {
      return this.#list.filter((item) => item[0] === String(name)).map((item) => item[1]);
    }
    has(name, value) {
      return this.#list.some((item) => item[0] === String(name) && (value === undefined || item[1] === String(value)));
    }
    set(name, value) {
      const at = this.#list.findIndex((item) => item[0] === String(name));
      if (at < 0) return this.append(name, value);
      this.#list = this.#list.filter((item, index) => index <= at || item[0] !== String(name));
      this.#list[at] = [String(name), String(value)];
      this.#changed(this);
    }
    sort() {
      this.#list.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
      this.#changed(this);
    }
    *entries() {
      for (let i = 0; i < this.#list.length; i++) yield [...this.#list[i]];
    }
    toString() {
      return this.#list.map((item) => item.map(escaped).join("=")).join("&");
    }
  }
  listed(URLSearchParams);
  const parse = (href, base) => {
    const text = native.url(String(href), base === undefined ? undefined : String(base));
    return text === undefined ? undefined : JSON.parse(text);
  };
  class URL {
    #parts;
    #params;
    constructor(href, base) {
      this.#parts = parse(href, base);
      if (this.#parts === undefined) throw new TypeError("new URL(...) received an invalid URL.");
      this.#follow();
    }
    #follow() {
      this.#params = new URLSearchParams(this.#parts.search, (params) => this.#change("search", params.toString()));
    }
    #change(field, value) {
      const text = native.change(this.#parts.href, field, String(value));
      if (text !== undefined) this.#parts = JSON.parse(text);
    }
    static canParse(href, base) {
      return parse(href, base) !== undefined;
    }
    static parse(href, base) {
      return URL.canParse(href, base) ? new URL(href, base) : null;
    }
    static {
      for (const field of ["protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"])
        Object.defineProperty(this.prototype, field, {
          configurable: true,
          get() {
            return this.#parts[field];
          },
          set(value) {
            this.#change(field, value);
            if (field === "search") this.#follow();
          },
        });
    }
    get href() {
      return this.#parts.href;
    }
    set href(value) {
      const parts = parse(value);
      if (parts === undefined) throw new TypeError("URL.href received an invalid URL.");
      this.#parts = parts;
      this.#follow();
    }
    get origin() {
      return this.#parts.origin;
    }
    get searchParams() {
      return this.#params;
    }
    toString() {
      return this.#parts.href;
    }
    toJSON() {
      return this.#parts.href;
    }
  }
  class Headers {
    #map = new Map();
    constructor(from) {
      if (from !== undefined && from !== null) for (const [name, value] of entriesOf(from)) this.append(name, value);
    }
    static #key(name) {
      const key = String(name).toLowerCase();
      if (!/^[!#$%&'*+.^_`|~0-9a-z-]+$/.test(key)) throw new TypeError(`Invalid header name: ${JSON.stringify(key)}`);
      return key;
    }
    append(name, value) {
      const key = Headers.#key(name);
      const old = this.#map.get(key);
      const text = String(value).trim();
      this.#map.set(key, old === undefined ? text : `${old}, ${text}`);
    }
    set(name, value) {
      this.#map.set(Headers.#key(name), String(value).trim());
    }
    get(name) {
      return this.#map.get(Headers.#key(name)) ?? null;
    }
    has(name) {
      return this.#map.has(Headers.#key(name));
    }
    delete(name) {
      this.#map.delete(Headers.#key(name));
    }
    *entries() {
      for (const name of [...this.#map.keys()].sort()) yield [name, this.#map.get(name)];
    }
  }
  listed(Headers);

  // How a value is shown.
  const quoted = (text) => JSON.stringify(text);
  const inspect = (value, seen, depth) => {
    if (typeof value === "string") return quoted(value);
    if (typeof value === "bigint") return `${value}n`;
    if (typeof value === "symbol") return value.toString();
    if (value === null || (typeof value !== "object" && typeof value !== "function")) return String(value);
    if (typeof value === "function") {
      if (Object.getOwnPropertyDescriptor(value, "prototype")?.writable !== false) return "[opaque reference]";
      const parent = Object.getPrototypeOf(value).name;
      return `[class ${value.name || "(anonymous)"}${parent ? ` extends ${parent}` : ""}]`;
    }
    if (depth > 32) return "...";
    if (seen.has(value)) return "[Circular]";
    seen.add(value);
    try {
      return body(value, (item) => inspect(item, seen, depth + 1));
    } finally {
      seen.delete(value);
    }
  };
  const body = (value, item) => {
    if (Array.isArray(value)) return `[${Array.from(value, item).join(",")}]`;
    if (value instanceof Promise) return "[Promise (await it to get its value)]";
    if (value instanceof Date) return Number.isFinite(value.getTime()) ? value.toISOString() : "Invalid Date";
    if (value instanceof Map)
      return `Map(${value.size}) [${[...value].map(([key, own]) => `[${item(key)},${item(own)}]`).join(",")}]`;
    if (value instanceof Set) return `Set(${value.size}) [${[...value].map(item).join(",")}]`;
    if (value instanceof WeakMap) return "WeakMap { <items unknown> }";
    if (value instanceof WeakSet) return "WeakSet { <items unknown> }";
    if (value instanceof Headers) return `Headers ${JSON.stringify(Object.fromEntries(value))}`;
    if (value instanceof ArrayBuffer) return `ArrayBuffer { byteLength: ${value.byteLength} }`;
    if (value instanceof DataView)
      return `DataView { byteLength: ${value.byteLength}, byteOffset: ${value.byteOffset} }`;
    if (ArrayBuffer.isView(value)) return `${value.constructor.name}(${value.length}) [${Array.from(value, item).join(",")}]`;
    if (value instanceof Error || value instanceof RegExp || value instanceof URL || value instanceof URLSearchParams)
      return String(value);
    const fields = Object.keys(value).map((key) => {
      const own = Object.getOwnPropertyDescriptor(value, key);
      if (own !== undefined && (own.get || own.set))
        return `${quoted(key)}:[${[own.get && "Getter", own.set && "Setter"].filter(Boolean).join("/")}]`;
      return `${quoted(key)}:${item(value[key])}`;
    });
    const type = Object.getPrototypeOf(value)?.constructor;
    const name = typeof type === "function" && type !== Object ? type.name : "";
    return `${name ? `${name} ` : ""}{${fields.join(",")}}`;
  };
  const shown = (value) => (typeof value === "string" ? value : inspect(value, new Set(), 0));

  // The console.
  const logs = [];
  let indent = "";
  const say = (prefix, message) => {
    logs.push(prefix + (indent === "" ? message : message.replace(/^/gm, indent)));
  };
  const spoken = (values) => values.map(shown).join(" ");
  const table = (data, columns) => {
    if (typeof data !== "object" || data === null) return shown(data);
    const cells = (item) =>
      typeof item === "object" && item !== null && !Array.isArray(item) ? item : { Value: item };
    const rows = Object.entries(data).map(([index, item]) => [index, cells(item)]);
    const names = columns ?? [...new Set(rows.flatMap(([, item]) => Object.keys(item)))];
    const cell = (value) => (value === undefined ? "" : shown(value));
    const lines = rows.map(([index, item]) => [index, ...names.map((name) => cell(item[name]))]);
    return [["(index)", ...names], ...lines].map((line) => line.join("\t")).join("\n");
  };
  const counts = new Map();
  const timers = new Map();
  const label = (value) => (value === undefined ? "default" : String(value));
  const elapsed = (name, method) => {
    const start = timers.get(name);
    if (start === undefined) return say("[warn] ", `No such label '${name}' for console.${method}()`);
    const time = Date.now() - start;
    return time < 1000 ? `${time.toFixed(3)}ms` : `${(time / 1000).toFixed(3)}s`;
  };
  const group = (...values) => {
    if (values.length > 0) say("", spoken(values));
    indent += "  ";
  };
  const console = {
    log: (...values) => say("", spoken(values)),
    info: (...values) => say("", spoken(values)),
    debug: (...values) => say("[debug] ", spoken(values)),
    warn: (...values) => say("[warn] ", spoken(values)),
    error: (...values) => say("[error] ", spoken(values)),
    dir: (value) => say("", shown(value)),
    table: (data, columns) => say("", table(data, columns)),
    trace: (...values) => say("[error] ", values.length === 0 ? "Trace" : `Trace: ${spoken(values)}`),
    assert(held, ...values) {
      if (held) return;
      const separator = typeof values[0] === "string" ? ": " : " ";
      say("[error] ", values.length === 0 ? "Assertion failed" : `Assertion failed${separator}${spoken(values)}`);
    },
    count(value) {
      const name = label(value);
      counts.set(name, (counts.get(name) ?? 0) + 1);
      say("", `${name}: ${counts.get(name)}`);
    },
    countReset(value) {
      const name = label(value);
      if (!counts.has(name)) return say("[warn] ", `Count for '${name}' does not exist`);
      counts.set(name, 0);
    },
    group,
    groupCollapsed: group,
    groupEnd() {
      indent = indent.slice(2);
    },
    time(value) {
      const name = label(value);
      if (timers.has(name)) return say("[warn] ", `Label '${name}' already exists for console.time()`);
      timers.set(name, Date.now());
    },
    timeLog(value, ...values) {
      const name = label(value);
      const time = elapsed(name, "timeLog");
      if (time !== undefined) say("", spoken([`${name}: ${time}`, ...values]));
    },
    timeEnd(value) {
      const name = label(value);
      const time = elapsed(name, "timeEnd");
      if (time === undefined) return;
      timers.delete(name);
      say("", `${name}: ${time}`);
    },
  };

  // What crosses to a tool, or comes back as the result.
  const DEPTH = 256;
  const crossing = (place, depth, seen) => (value) => {
    const inner = crossing(place, depth + 1, seen);
    if (value === undefined || typeof value === "function") return undefined;
    if (value === null || typeof value === "string" || typeof value === "boolean") return value;
    if (typeof value === "number") return Number.isFinite(value) ? value : null;
    if (typeof value === "bigint")
      throw refusal("InvalidDataValue", "A BigInt cannot cross to the host; pass text instead, e.g. `String(n)`.", [], TypeError);
    if (typeof value === "symbol")
      throw refusal("InvalidDataValue", "A Symbol cannot cross to the host.", [], TypeError);
    if (place === "the host" && typeof value.toJSON === "function" && !(value instanceof Date) && !(value instanceof Buffer))
      return inner(value.toJSON());
    if (value instanceof Date) return Number.isFinite(value.getTime()) ? value.toISOString() : null;
    if (value instanceof URL) return value.href;
    if (value instanceof URLSearchParams) return value.toString();
    if (value instanceof Headers) return Object.fromEntries(value);
    if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
      const name = value instanceof Buffer ? "Uint8Array" : value.constructor.name;
      const how =
        name === "ArrayBuffer"
          ? "text instead, e.g. `new TextDecoder().decode(buffer)` or `new Uint8Array(buffer).toBase64()`"
          : name === "Uint8Array"
            ? "text instead, e.g. `new TextDecoder().decode(bytes)` or `bytes.toBase64()`"
            : "plain values instead, e.g. `Array.from(values)`";
      const text = `${/^[AEIO]/.test(name) ? "An" : "A"} ${name} cannot cross to ${place}; pass ${how}.`;
      throw refusal("InvalidDataValue", text, [], place === "a tool" ? Error : TypeError);
    }
    if (seen.has(value))
      throw refusal("InvalidDataValue", "A circular value cannot cross to the host.", [], TypeError);
    if (depth > DEPTH) throw new RangeError(`A value cannot nest deeper than ${DEPTH} levels.`);
    seen.add(value);
    try {
      if (Array.isArray(value) || value instanceof Set) return Array.from(value, (item) => inner(item) ?? null);
      const fields =
        value instanceof Error
          ? [["name", value.name], ["message", value.message], ...Object.entries(value)]
          : value instanceof Map || value instanceof RegExp
            ? []
            : Object.entries(value);
      const made = {};
      for (const [key, item] of fields) {
        if (key === "__proto__") continue;
        const own = inner(item);
        if (own !== undefined) made[key] = own;
      }
      return made;
    } finally {
      seen.delete(value);
    }
  };
  const cross = (value, place) => crossing(place, 0, new Set())(value);
  // Whether something in it is still to come.
  const promised = (value, seen = new Set()) => {
    if (typeof value !== "object" || value === null || seen.has(value)) return false;
    if (value instanceof Promise) return true;
    seen.add(value);
    if (Array.isArray(value)) return value.some((item) => promised(item, seen));
    const type = Object.getPrototypeOf(value);
    return (type === Object.prototype || type === null) && Object.values(value).some((item) => promised(item, seen));
  };
  const settled = async (value) => {
    const own = await value;
    if (!promised(own)) return own;
    if (Array.isArray(own)) return Promise.all(own.map(settled));
    const fields = await Promise.all(Object.entries(own).map(async ([key, item]) => [key, await settled(item)]));
    return Object.fromEntries(fields);
  };

  // Calls to the host.
  const waiting = new Map();
  let last = 0;
  const failed = ({ kind, message, suggestions }, trace, Type) => {
    const error = refusal(kind, message, suggestions, Type);
    if (trace !== undefined) kinds.get(error).trace = trace;
    return error;
  };
  const start = (kind, path, input, make) => {
    const id = ++last;
    const trace = native.trace();
    return new Promise((resolve, reject) => {
      waiting.set(id, {
        resolve: (value) => resolve(make ? make(value) : value),
        reject: (error) => reject(failed(error, trace, make ? TypeError : Error)),
      });
      native.send(JSON.stringify({ [kind]: path, id, input }));
    });
  };
  const call = async (path, values) => {
    if (values.length > 1)
      throw refusal("InvalidToolInput", `Tool '${path.join(".")}' expects at most one input object.`);
    const input = values.length === 0 ? {} : promised(values[0]) ? await settled(values[0]) : values[0];
    return start("call", path, cross(input, "a tool") ?? null);
  };
  const find = (input) => {
    const id = ++last;
    native.send(JSON.stringify({ search: cross(input, "a tool") ?? {}, id }));
    const answer = JSON.parse(native.answer(id));
    if (answer.error) throw failed(answer.error);
    return answer.value;
  };
  // Can be used directly, awaited or chained.
  const search = (input) => {
    const found = find(input);
    const later = () => Promise.resolve({ ...found });
    for (const name of ["then", "catch", "finally"])
      define(found, name, (...values) => later()[name](...values));
    return found;
  };

  class Response {
    #bytes;
    #used = false;
    #about;
    constructor(about) {
      this.#about = about;
      this.#bytes = decode64(about.body, Error);
      this.headers = new Headers(about.headers);
      this.type = "basic";
      for (const name of ["url", "status", "statusText", "redirected"]) this[name] = about[name];
      this.ok = about.status >= 200 && about.status < 300;
    }
    #take() {
      if (this.#used) throw new TypeError("Body has already been used.");
      this.#used = true;
      return this.#bytes;
    }
    get bodyUsed() {
      return this.#used;
    }
    get body() {
      const take = () => this.#take();
      let left = true;
      const next = async () => {
        const bytes = left ? take() : new Uint8Array();
        left = false;
        return bytes.length > 0 ? { value: bytes, done: false } : { value: undefined, done: true };
      };
      const stream = {
        getReader: () => ({
          read: next,
          releaseLock() {},
          async cancel() {
            left = false;
          },
        }),
        async cancel() {
          left = false;
        },
      };
      define(stream, Symbol.asyncIterator, () => ({
        next,
        [Symbol.asyncIterator]() {
          return this;
        },
      }));
      return stream;
    }
    async text() {
      return read8(this.#take()).replace(/^\ufeff/, "");
    }
    async json() {
      return JSON.parse(await this.text());
    }
    async bytes() {
      return this.#take();
    }
    async arrayBuffer() {
      return Uint8Array.from(this.#take()).buffer;
    }
    clone() {
      if (this.#used) throw new TypeError("Body has already been used.");
      return new Response(this.#about);
    }
  }
  const fetch = async (address, init = {}) => {
    const given = init ?? {};
    const sent = given.body;
    const bytes = sent instanceof ArrayBuffer || ArrayBuffer.isView(sent);
    if (sent !== undefined && sent !== null && typeof sent !== "string" && !bytes && !(sent instanceof URLSearchParams))
      throw new TypeError("A fetch body must be a string, a Uint8Array, an ArrayBuffer or URLSearchParams.");
    const headers = new Headers(given.headers);
    if (sent instanceof URLSearchParams && !headers.has("content-type"))
      headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
    if (typeof sent === "string" && !headers.has("content-type")) headers.set("content-type", "text/plain;charset=UTF-8");
    const input = { headers: [...headers] };
    if (given.method !== undefined) {
      if (typeof given.method !== "string") throw new TypeError("fetch expects a method written as text.");
      input.method = given.method;
    }
    if (given.redirect !== undefined) input.redirect = String(given.redirect);
    if (sent !== undefined && sent !== null) input.body = encode64(bytes ? view(sent) : utf8(String(sent)));
    return start("fetch", String(address), input, (about) => new Response(about));
  };

  // The tools, by name.
  const branch = (path, tree) => {
    const own = (name) => typeof name === "string" && tree !== null && Object.hasOwn(tree, name);
    return new Proxy(() => {}, {
      apply: (_, self, values) => (path.length === 1 && path[0] === "search" && tree === null
        ? (async () => find(typeof values[0] === "string" ? { query: values[0] } : (values[0] ?? {})))()
        : call(path, values)),
      get: (target, name) => {
        if (name === Symbol.toPrimitive) return () => "[object Object]";
        if (typeof name === "symbol" || (name === "then" && !own(name))) return undefined;
        if (name === "toJSON" && !own(name)) return () => ({});
        return branch([...path, name], own(name) ? tree[name] : null);
      },
      has: (_, name) => own(name),
      ownKeys: () => Object.keys(tree ?? {}),
      getOwnPropertyDescriptor: (_, name) =>
        own(name) ? { value: branch([...path, name], tree[name]), enumerable: true, configurable: true, writable: false } : undefined,
      set: () => false,
      deleteProperty: () => false,
      setPrototypeOf: () => false,
    });
  };

  // Words as people read them, in English.
  const plainNumber = Number.prototype.toFixed;
  define(Number.prototype, "toLocaleString", function toLocaleString(_, options = {}) {
    const value = Number(this);
    if (!Number.isFinite(value)) return Number.isNaN(value) ? "NaN" : value < 0 ? "-∞" : "∞";
    const percent = options.style === "percent";
    const least = options.minimumFractionDigits ?? (options.style === "currency" ? 2 : 0);
    const most = options.maximumFractionDigits ?? Math.max(least, options.style === "currency" ? 2 : percent ? 0 : 3);
    let [whole, part = ""] = plainNumber.call(Math.abs(percent ? value * 100 : value), most).split(".");
    while (part.length > least && part.endsWith("0")) part = part.slice(0, -1);
    if (options.useGrouping !== false) whole = whole.replace(/\B(?=(?:\d{3})+$)/g, ",");
    const symbols = { USD: "$", EUR: "€", GBP: "£", JPY: "¥" };
    const unit = options.style === "currency" ? (symbols[options.currency] ?? `${options.currency} `) : "";
    const zero = Number(whole.replace(/,/g, "")) === 0 && Number(part) === 0;
    return `${value < 0 && !zero ? "-" : ""}${unit}${whole}${part ? `.${part}` : ""}${percent ? "%" : ""}`;
  });
  const fold = (text) => text.normalize("NFD").replace(/\p{M}/gu, "");
  define(String.prototype, "localeCompare", function localeCompare(other) {
    const [left, right] = [String(this), String(other)];
    const steps = [(text) => fold(text).toLowerCase(), (text) => text.normalize("NFD").toLowerCase()];
    for (const step of steps) {
      const [a, b] = [step(left), step(right)];
      if (a !== b) return a < b ? -1 : 1;
    }
    // Lower case comes first.
    return left === right ? 0 : left > right ? -1 : 1;
  });
  const zoned = (date, options) => {
    if (options?.timeZone === undefined) return date;
    const shift = native.shift(date.getTime(), String(options.timeZone));
    if (shift === undefined) throw new RangeError(`Invalid time zone specified: ${options.timeZone}`);
    return new Date(date.getTime() + (shift + date.getTimezoneOffset()) * 60000);
  };
  const pad = (value) => String(value).padStart(2, "0");
  const day = (date) => `${date.getMonth() + 1}/${date.getDate()}/${date.getFullYear()}`;
  const hour = (date) =>
    `${date.getHours() % 12 || 12}:${pad(date.getMinutes())}:${pad(date.getSeconds())} ${date.getHours() < 12 ? "AM" : "PM"}`;
  const told = { toLocaleDateString: day, toLocaleTimeString: hour, toLocaleString: (date) => `${day(date)}, ${hour(date)}` };
  for (const [name, write] of Object.entries(told))
    define(Date.prototype, name, function (_, options) {
      return Number.isNaN(this.getTime()) ? "Invalid Date" : write(zoned(this, options));
    });

  define(Array, "fromAsync", async function fromAsync(items, map, self) {
    const made = [];
    const source = typeof (items[Symbol.asyncIterator] ?? items[Symbol.iterator]) === "function" ? items : Array.from(items);
    for await (const item of source) made.push(map === undefined ? item : await map.call(self, item, made.length));
    return made;
  });
  define(Math, "sumPrecise", (items) => {
    // Every rounding error is kept, then added at the end.
    let sum = 0;
    let lost = 0;
    for (const item of items) {
      const next = sum + item;
      lost += Math.abs(sum) >= Math.abs(item) ? sum - next + item : item - next + sum;
      sum = next;
    }
    return Number.isFinite(sum) ? sum + lost : sum;
  });

  const copied = (value, seen) => {
    if (typeof value === "function" || typeof value === "symbol" || value instanceof Promise || value instanceof WeakMap || value instanceof WeakSet)
      throw new TypeError(`DataCloneError: ${typeof value === "function" ? "a function" : "the value"} could not be cloned.`);
    if (typeof value !== "object" || value === null) return value;
    if (seen.has(value)) return seen.get(value);
    const keep = (made) => (seen.set(value, made), made);
    if (value instanceof Date) return keep(new Date(value.getTime()));
    if (value instanceof RegExp) return keep(new RegExp(value.source, value.flags));
    if (value instanceof ArrayBuffer) return keep(value.slice(0));
    if (ArrayBuffer.isView(value) && !(value instanceof DataView)) return keep(value.slice());
    if (value instanceof Map) {
      const made = keep(new Map());
      for (const [key, item] of value) made.set(copied(key, seen), copied(item, seen));
      return made;
    }
    if (value instanceof Set) {
      const made = keep(new Set());
      for (const item of value) made.add(copied(item, seen));
      return made;
    }
    if (value instanceof Error) {
      const made = keep(new (global[value.name] ?? Error)(value.message));
      if (Object.hasOwn(value, "cause")) define(made, "cause", copied(value.cause, seen));
      return made;
    }
    const made = keep(Array.isArray(value) ? new Array(value.length) : {});
    for (const [key, item] of Object.entries(value)) made[key] = copied(item, seen);
    return made;
  };

  // Modules are globals by another name.
  const modules = {
    url: () => ({ URL, URLSearchParams }),
    util: () => ({ TextEncoder, TextDecoder }),
    buffer: () => ({ Buffer, atob: globals.atob, btoa: globals.btoa }),
    crypto: () => globals.crypto,
    console: () => console,
  };
  const load = (name) => {
    const own = String(name).replace(/^node:/, "");
    if (Object.hasOwn(modules, own)) return modules[own]();
    throw new Error(`Cannot import ${JSON.stringify(String(name))}: this runtime doesn't provide it.`);
  };
  const globals = {
    console,
    TextEncoder,
    TextDecoder,
    Buffer,
    URL,
    URLSearchParams,
    Headers,
    atob: (text) => letters(decode64(text, invalid)),
    btoa: (text) => encode64(binary(text)),
    structuredClone: (value) => copied(value, new Map()),
    crypto: {
      randomUUID: () => {
        const bytes = decode64(native.random(16), Error);
        bytes[6] = (bytes[6] & 15) | 64;
        bytes[8] = (bytes[8] & 63) | 128;
        return bytes.toHex().replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, "$1-$2-$3-$4-$5");
      },
      getRandomValues(target) {
        view(target).set(decode64(native.random(target.byteLength), Error));
        return target;
      },
    },
    fetch,
    search: (input) => search(typeof input === "string" ? { query: input } : (input ?? {})),
    require: load,
    [native.load]: async (name) => load(name),
  };

  // The failure a program ends with.
  const trace = (error) => {
    const stack = kinds.get(error)?.trace ?? error.stack;
    return typeof stack === "string" ? stack : "";
  };
  const explain = (thrown) => {
    if (!(thrown instanceof Error))
      return { kind: "ExecutionFailure", header: `Uncaught ${shown(thrown)}`, stack: "" };
    const known = kinds.get(thrown);
    const about = { kind: known?.kind ?? "ExecutionFailure", header: String(thrown), stack: trace(thrown) };
    return known?.suggestions?.length ? { ...about, suggestions: known.suggestions } : about;
  };
  const end = (outcome) => native.finish(JSON.stringify(outcome));

  return {
    install(tree, bindings) {
      for (const [name, value] of Object.entries({ ...globals, tools: branch([], tree), ...bindings }))
        Object.defineProperty(global, name, { value, writable: false, configurable: true, enumerable: false });
      for (const name of ["eval", "Intl", "Temporal", "Atomics", "SharedArrayBuffer", "WebAssembly"]) delete global[name];
    },
    run(program) {
      program()
        .then(settled)
        .then((value) => {
          const own = cross(value, "the host") ?? null;
          end({ value: own, text: typeof own === "string" ? own : JSON.stringify(own) });
        })
        .catch((thrown) => end({ error: explain(thrown) }));
    },
    settle(text) {
      const answer = JSON.parse(text);
      const own = waiting.get(answer.id);
      if (own === undefined) return;
      waiting.delete(answer.id);
      if (answer.error) own.reject(answer.error);
      else own.resolve(answer.value);
    },
    waits: () => waiting.size,
    explain: (thrown) => JSON.stringify(explain(thrown)),
    logs: () => JSON.stringify(logs),
  };
})
