// vimp's master list: the part that does not need Cloudflare (validation, the live list, keys,
// join ids, rate limits, the routes). `index.ts` wraps it in a Worker and a Durable Object; the
// tests drive it directly with an in-memory store and a clock of their own.
//
// Reachability: a Worker cannot send UDP, so a heartbeat is trusted as it is. The address is
// always the caller's own IP (never one from the body), and the launcher asks every listed server
// for its status itself (the UDP `getinfo` query, padded so an answer is never larger than its
// question): a server that does not answer shows as not answering, as on FiveM.
//
// Privacy: a listed server's IP is part of its listing (as on FiveM). Nothing else about a caller
// is kept: rate limits count a salted hash of the IP, in memory only, and nothing is logged.

/** Seconds between heartbeats asked of a server; a listing ends after `EXPIRE_S` without one. */
export const HEARTBEAT_S = 60;
export const EXPIRE_S = 180;
/** A slot heartbeating more often than this is refused (a server sends one a minute). */
export const MIN_HEARTBEAT_GAP_S = 10;

export const LIMITS = {
  body: 4096,
  name: 64,
  description: 180,
  tag: 24,
  tags: 12,
  gametype: 32,
  url: 200,
  locale: 16,
  version: 32,
  maxClients: 1024,
  /** Servers listed at once with one key, and ports one key may ever use. */
  livePerKey: 4,
  slotsPerKey: 8,
  /** Servers listed at once from one IP, and in all. */
  livePerIp: 8,
  live: 5000,
  /** Keys made a day: from one IP, and in all. */
  keysPerIpDay: 3,
  keysDay: 1000,
  /** Requests a minute from one IP. */
  heartbeatsPerMin: 20,
  listsPerMin: 30,
  joinsPerMin: 60,
  /** Servers a page of `GET /servers` (default, most). */
  perPage: 100,
  maxPerPage: 200,
} as const;

/** What the Durable Object keeps: listing keys (hashed) and join ids. */
export interface Store {
  hasKey(hash: string): boolean;
  addKey(hash: string, now: number): void;
  /** The join id of a key's port, if it ever had one. */
  slotId(keyHash: string, port: number): string | null;
  slotCount(keyHash: string): number;
  /** The key and port of a join id. */
  slot(id: string): { keyHash: string; port: number } | null;
  addSlot(id: string, keyHash: string, port: number, now: number): void;
}

export class MemoryStore implements Store {
  keys = new Map<string, number>();
  slots = new Map<string, { keyHash: string; port: number }>();
  hasKey(hash: string) {
    return this.keys.has(hash);
  }
  addKey(hash: string, now: number) {
    this.keys.set(hash, now);
  }
  slotId(keyHash: string, port: number) {
    for (const [id, s] of this.slots) if (s.keyHash === keyHash && s.port === port) return id;
    return null;
  }
  slotCount(keyHash: string) {
    let n = 0;
    for (const s of this.slots.values()) if (s.keyHash === keyHash) n++;
    return n;
  }
  slot(id: string) {
    return this.slots.get(id) ?? null;
  }
  addSlot(id: string, keyHash: string, port: number, _now: number) {
    this.slots.set(id, { keyHash, port });
  }
}

/** A server's public details, as listed. */
export interface Info {
  name: string;
  description: string;
  tags: string[];
  gametype: string;
  icon: string;
  banner: string;
  clients: number;
  maxClients: number;
  protocol: number;
  locale: string;
  version: string;
  password: boolean;
}

interface Live {
  id: string;
  keyHash: string;
  ip: string;
  port: number;
  info: Info;
  seen: number;
}

export type Result<T> = { ok: true; value: T } | { ok: false; status: number; error: string };
const fail = (status: number, error: string): { ok: false; status: number; error: string } => ({ ok: false, status, error });

// ---------------------------------------------------------------------------------------------
// Validation

/** Control characters, and the invisible ones that reorder or hide text. */
const UNSAFE = /[\p{Cc}​-‏‪-‮⁠-⁩﻿]/gu;

/** `s` without unsafe characters, trimmed, cut to `max` characters (code points). */
export function clean(s: string, max: number): string {
  const t = s.replace(UNSAFE, " ").replace(/\s+/g, " ").trim();
  return Array.from(t).slice(0, max).join("").trim();
}

type Body = Record<string, unknown>;

function str(b: Body, k: string, max: number, required = false): Result<string> {
  const v = b[k];
  if (v === undefined || v === null) return required ? fail(400, `${k}: missing`) : { ok: true, value: "" };
  if (typeof v !== "string") return fail(400, `${k}: not a string`);
  if (v.length > max * 4 + 64) return fail(400, `${k}: too long (at most ${max} characters)`);
  const c = clean(v, max);
  if (required && !c) return fail(400, `${k}: empty`);
  return { ok: true, value: c };
}

function int(b: Body, k: string, min: number, max: number, def?: number): Result<number> {
  const v = b[k];
  if (v === undefined && def !== undefined) return { ok: true, value: def };
  if (typeof v !== "number" || !Number.isInteger(v) || v < min || v > max) return fail(400, `${k}: a whole number from ${min} to ${max}`);
  return { ok: true, value: v };
}

function url(b: Body, k: string): Result<string> {
  const s = str(b, k, LIMITS.url);
  if (!s.ok || !s.value) return s;
  const l = s.value.toLowerCase();
  if (!(l.startsWith("https://") || l.startsWith("http://")) || /\s/.test(s.value)) return fail(400, `${k}: not an http(s) address`);
  try {
    new URL(s.value);
  } catch {
    return fail(400, `${k}: not an http(s) address`);
  }
  return s;
}

function tags(b: Body): Result<string[]> {
  const v = b.tags;
  if (v === undefined || v === null) return { ok: true, value: [] };
  let list: unknown[];
  if (typeof v === "string") list = v.split(",");
  else if (Array.isArray(v)) list = v;
  else return fail(400, "tags: a list of words");
  if (list.length > LIMITS.tags * 4) return fail(400, `tags: at most ${LIMITS.tags}`);
  const out: string[] = [];
  for (const t of list) {
    if (typeof t !== "string") return fail(400, "tags: a list of words");
    const c = clean(t.replace(/,/g, " "), LIMITS.tag);
    if (c && !out.some((x) => x.toLowerCase() === c.toLowerCase())) out.push(c);
  }
  return { ok: true, value: out.slice(0, LIMITS.tags) };
}

export const KEY_RE = /^vimp_[A-Za-z0-9_-]{43}$/;
const LOCALE_RE = /^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8}){0,3}$/;

export interface Heartbeat {
  key: string;
  port: number;
  info: Info;
  /** The server is shutting down: unlist it now. */
  bye: boolean;
}

/** Reads a heartbeat's JSON body (already size-checked). */
export function parseHeartbeat(text: string): Result<Heartbeat> {
  let b: unknown;
  try {
    b = JSON.parse(text);
  } catch {
    return fail(400, "the body is not JSON");
  }
  if (typeof b !== "object" || b === null || Array.isArray(b)) return fail(400, "the body is not a JSON object");
  const o = b as Body;
  if (typeof o.key !== "string" || !KEY_RE.test(o.key)) return fail(401, "key: not a listing key (get one with POST /keys)");
  const port = int(o, "port", 1, 65535);
  if (!port.ok) return port;
  if (o.bye === true) {
    const empty: Info = { name: "", description: "", tags: [], gametype: "", icon: "", banner: "", clients: 0, maxClients: 1, protocol: 0, locale: "", version: "", password: false };
    return { ok: true, value: { key: o.key, port: port.value, info: empty, bye: true } };
  }
  const name = str(o, "name", LIMITS.name, true);
  if (!name.ok) return name;
  const description = str(o, "description", LIMITS.description);
  if (!description.ok) return description;
  const t = tags(o);
  if (!t.ok) return t;
  const gametype = str(o, "gametype", LIMITS.gametype);
  if (!gametype.ok) return gametype;
  const icon = url(o, "icon");
  if (!icon.ok) return icon;
  const banner = url(o, "banner");
  if (!banner.ok) return banner;
  const maxClients = int(o, "maxClients", 1, LIMITS.maxClients);
  if (!maxClients.ok) return maxClients;
  const clients = int(o, "clients", 0, LIMITS.maxClients);
  if (!clients.ok) return clients;
  const protocol = int(o, "protocol", 0, 65535);
  if (!protocol.ok) return protocol;
  const locale = str(o, "locale", LIMITS.locale);
  if (!locale.ok) return locale;
  if (locale.value && !LOCALE_RE.test(locale.value)) return fail(400, "locale: like en-US");
  const version = str(o, "version", LIMITS.version);
  if (!version.ok) return version;
  if (o.password !== undefined && typeof o.password !== "boolean") return fail(400, "password: true or false");
  return {
    ok: true,
    value: {
      key: o.key,
      port: port.value,
      bye: false,
      info: {
        name: name.value,
        description: description.value,
        tags: t.value,
        gametype: gametype.value,
        icon: icon.value,
        banner: banner.value,
        clients: Math.min(clients.value, maxClients.value),
        maxClients: maxClients.value,
        protocol: protocol.value,
        locale: locale.value,
        version: version.value,
        password: o.password === true,
      },
    },
  };
}

/** A public IPv4 address (vimp's servers and launchers speak IPv4 only). */
export function publicIpv4(ip: string, allowPrivate = false): boolean {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(ip);
  if (!m) return false;
  const o = m.slice(1).map(Number);
  if (o.some((x) => x > 255)) return false;
  if (allowPrivate) return true;
  const [a, b] = o;
  return !(
    a === 0 ||
    a === 10 ||
    a === 127 ||
    (a === 100 && b >= 64 && b <= 127) ||
    (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 192 && b === 0 && o[2] === 0) ||
    (a === 198 && (b === 18 || b === 19)) ||
    a >= 224
  );
}

// ---------------------------------------------------------------------------------------------
// Ids, keys, hashes

/** Join id characters: lower case, no 0/1/i/l/o (read aloud and typed without mistakes). */
export const ID_ALPHABET = "23456789abcdefghjkmnpqrstuvwxyz";
/** Seven characters: never a six-character room code or a ten-character address code. */
export const ID_LEN = 7;
export const ID_RE = new RegExp(`^[${ID_ALPHABET}]{${ID_LEN}}$`);

export interface Random {
  bytes(n: number): Uint8Array;
}
export const cryptoRandom: Random = { bytes: (n) => crypto.getRandomValues(new Uint8Array(n)) };

export function newId(r: Random): string {
  // 31 symbols: reject bytes >= 248 so each is equally likely.
  let s = "";
  while (s.length < ID_LEN) {
    for (const b of r.bytes(16)) {
      if (b < 248 && s.length < ID_LEN) s += ID_ALPHABET[b % 31];
    }
  }
  return s;
}

function b64url(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function newKey(r: Random): string {
  return "vimp_" + b64url(r.bytes(32));
}

export async function sha256(s: string): Promise<string> {
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s)));
  return Array.from(d, (b) => b.toString(16).padStart(2, "0")).join("");
}

// ---------------------------------------------------------------------------------------------
// Rate limits (fixed windows, in memory)

export class RateLimiter {
  private hits = new Map<string, { start: number; n: number }>();
  /** Counts a hit; false if `bucket` already had `limit` in this window. */
  hit(bucket: string, limit: number, windowMs: number, now: number): boolean {
    const h = this.hits.get(bucket);
    if (!h || now - h.start >= windowMs) {
      if (this.hits.size > 100_000) this.sweep(now, windowMs);
      this.hits.set(bucket, { start: now, n: 1 });
      return true;
    }
    if (h.n >= limit) return false;
    h.n++;
    return true;
  }
  private sweep(now: number, windowMs: number) {
    for (const [k, h] of this.hits) if (now - h.start >= windowMs) this.hits.delete(k);
    // Still full (a flood of addresses): start over rather than grow without bound.
    if (this.hits.size > 100_000) this.hits.clear();
  }
}

// ---------------------------------------------------------------------------------------------
// The registry

export interface Listed extends Info {
  id: string;
  address: string;
  /** Seconds since its last heartbeat. */
  lastSeen: number;
}

export interface Page {
  page: number;
  per: number;
  total: number;
  pages: number;
  servers: Listed[];
}

export class Registry {
  private live = new Map<string, Live>();
  private keysToday = { day: -1, n: 0 };
  private pruned = 0;
  constructor(
    readonly store: Store,
    private readonly random: Random = cryptoRandom,
  ) {}

  /** Drops listings with no heartbeat for `EXPIRE_S`. */
  prune(now: number, force = false) {
    if (!force && now - this.pruned < 5000) return;
    this.pruned = now;
    for (const [id, l] of this.live) if (now - l.seen >= EXPIRE_S * 1000) this.live.delete(id);
  }

  size(now: number): number {
    this.prune(now, true);
    return this.live.size;
  }

  /** A new key; `perIp`: the caller may make one more today (checked by the caller's limiter). */
  async makeKey(now: number): Promise<Result<string>> {
    const day = Math.floor(now / 86_400_000);
    if (this.keysToday.day !== day) this.keysToday = { day, n: 0 };
    if (this.keysToday.n >= LIMITS.keysDay) return fail(429, "too many keys made today: try again tomorrow");
    const key = newKey(this.random);
    this.store.addKey(await sha256(key), now);
    this.keysToday.n++;
    return { ok: true, value: key };
  }

  async heartbeat(hb: Heartbeat, ip: string, now: number): Promise<Result<{ id: string; listed: boolean }>> {
    this.prune(now);
    const keyHash = await sha256(hb.key);
    if (!this.store.hasKey(keyHash)) return fail(401, "key: unknown listing key (get one with POST /keys)");
    let id = this.store.slotId(keyHash, hb.port);
    if (hb.bye) {
      if (id) this.live.delete(id);
      return { ok: true, value: { id: id ?? "", listed: false } };
    }
    const cur = id ? this.live.get(id) : undefined;
    if (cur && now - cur.seen < MIN_HEARTBEAT_GAP_S * 1000) return fail(429, `heartbeats too often: one every ${HEARTBEAT_S} s`);
    if (!cur) {
      let liveForKey = 0;
      let liveForIp = 0;
      for (const l of this.live.values()) {
        if (l.keyHash === keyHash) liveForKey++;
        if (l.ip === ip) liveForIp++;
      }
      if (liveForKey >= LIMITS.livePerKey) return fail(403, `this key already lists ${LIMITS.livePerKey} servers`);
      if (liveForIp >= LIMITS.livePerIp) return fail(403, `this address already lists ${LIMITS.livePerIp} servers`);
      if (this.live.size >= LIMITS.live) return fail(503, "the list is full: try again later");
    }
    if (!id) {
      if (this.store.slotCount(keyHash) >= LIMITS.slotsPerKey) return fail(403, `this key has been used on ${LIMITS.slotsPerKey} ports: get a new key`);
      do id = newId(this.random);
      while (this.store.slot(id));
      this.store.addSlot(id, keyHash, hb.port, now);
    }
    this.live.set(id, { id, keyHash, ip, port: hb.port, info: hb.info, seen: now });
    return { ok: true, value: { id, listed: true } };
  }

  private listed(l: Live, now: number): Listed {
    return { id: l.id, address: `${l.ip}:${l.port}`, ...l.info, lastSeen: Math.max(0, Math.round((now - l.seen) / 1000)) };
  }

  /** A page of the list: most players first, then by name and id (a stable order). */
  list(page: number, per: number, now: number): Page {
    this.prune(now, true);
    const all = [...this.live.values()].sort(
      (a, b) => b.info.clients - a.info.clients || a.info.name.toLowerCase().localeCompare(b.info.name.toLowerCase()) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
    );
    const total = all.length;
    const pages = Math.max(1, Math.ceil(total / per));
    const servers = all.slice(page * per, page * per + per).map((l) => this.listed(l, now));
    return { page, per, total, pages, servers };
  }

  /** A join id's server: listed now, known but offline, or unknown. */
  join(id: string, now: number): { state: "listed"; server: Listed } | { state: "offline" } | { state: "unknown" } {
    this.prune(now);
    const l = this.live.get(id);
    if (l && now - l.seen < EXPIRE_S * 1000) return { state: "listed", server: this.listed(l, now) };
    return this.store.slot(id) ? { state: "offline" } : { state: "unknown" };
  }
}

// ---------------------------------------------------------------------------------------------
// HTTP

export interface Deps {
  registry: Registry;
  limiter: RateLimiter;
  /** A salt for hashing caller IPs (random, in memory). */
  salt: string;
  now: () => number;
  /** Private and loopback callers may list (`wrangler dev` only). */
  allowPrivate: boolean;
}

const SECURITY = {
  "X-Content-Type-Options": "nosniff",
  "Referrer-Policy": "no-referrer",
  "X-Frame-Options": "DENY",
};
const CORS = { "Access-Control-Allow-Origin": "*", "Access-Control-Allow-Methods": "GET, OPTIONS", "Access-Control-Max-Age": "86400" };

export function json(body: unknown, status = 200, extra: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-store", ...SECURITY, ...extra } });
}

export function html(body: string, status = 200): Response {
  return new Response(body, {
    status,
    headers: {
      "Content-Type": "text/html; charset=utf-8",
      "Cache-Control": "no-store",
      "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
      ...SECURITY,
    },
  });
}

export function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c] ?? c);
}

const wantsHtml = (r: Request) => (r.headers.get("Accept") ?? "").includes("text/html");

/** `^1`..`^9` colour codes out of a name, for the join page. */
const plain = (s: string) => s.replace(/\^[0-9]/g, "");

function page(title: string, body: string): string {
  return `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${escapeHtml(title)}</title>
<style>body{font:16px/1.5 system-ui,sans-serif;background:#120c1c;color:#f3eefa;margin:0;display:grid;place-items:center;min-height:100vh}
main{max-width:34rem;padding:2rem;background:#1f1530;border-radius:12px}h1{font-size:1.4rem;margin:0 0 .5rem}p{color:#c9bedb}
a.b,button{display:inline-block;background:#ff4f9a;color:#fff;border:0;border-radius:8px;padding:.7rem 1.2rem;font:inherit;text-decoration:none;cursor:pointer}
code{background:#0c0814;padding:.2rem .4rem;border-radius:4px;word-break:break-all}</style></head><body><main>${body}</main></body></html>`;
}

/** The handler for every route; `ip` is the caller's (CF-Connecting-IP), `origin` this master's. */
export async function handle(req: Request, d: Deps): Promise<Response> {
  const u = new URL(req.url);
  const path = u.pathname.replace(/\/+$/, "") || "/";
  const now = d.now();
  const ip = req.headers.get("CF-Connecting-IP") ?? "";
  const who = await sha256(d.salt + ip);
  const limited = (route: string, limit: number, windowMs: number) => !d.limiter.hit(`${route}:${who}`, limit, windowMs, now);
  const tooMany = () => json({ error: "too many requests: slow down" }, 429, { "Retry-After": "60" });

  if (req.method === "OPTIONS") return new Response(null, { status: 204, headers: { ...CORS, ...SECURITY } });

  if (path === "/" && req.method === "GET") {
    return html(
      page(
        "vimp master list",
        `<h1>vimp master list</h1><p>Servers send a heartbeat here to be on the launcher's Internet list.</p>
<p>To list a server, get a listing key and put it in its server.cfg as <code>sv_licenseKey "…"</code> (or in vimp.ini as <code>license_key =</code>). Keep the key to yourself.</p>
<form method="post" action="/keys"><button type="submit">Get a listing key</button></form>`,
      ),
    );
  }

  if (path === "/keys") {
    if (req.method !== "POST") return json({ error: "POST to make a key" }, 405, { Allow: "POST" });
    // A form on another site may not make keys from a visitor's address.
    const origin = req.headers.get("Origin");
    if (origin && origin !== "null" && origin !== u.origin) return json({ error: "cross-site requests are not allowed" }, 403);
    if (limited("keys", LIMITS.keysPerIpDay, 86_400_000)) return tooMany();
    const k = await d.registry.makeKey(now);
    if (!k.ok) return json({ error: k.error }, k.status);
    if (wantsHtml(req)) {
      return html(
        page(
          "Your vimp listing key",
          `<h1>Your listing key</h1><p>Shown once: copy it now. Anyone with it can list servers in your name.</p><p><code>${escapeHtml(k.value)}</code></p>
<p>server.cfg: <code>sv_licenseKey "${escapeHtml(k.value)}"</code></p>`,
        ),
      );
    }
    return json({ key: k.value, note: 'keep it secret; put it in server.cfg as sv_licenseKey "<key>"' }, 201);
  }

  if (path === "/heartbeat") {
    if (req.method !== "POST") return json({ error: "POST a heartbeat" }, 405, { Allow: "POST" });
    if (limited("heartbeat", LIMITS.heartbeatsPerMin, 60_000)) return tooMany();
    if (!publicIpv4(ip, d.allowPrivate)) {
      return json({ error: "heartbeats must come over IPv4 from a public address (vimp servers are joined over IPv4)" }, 400);
    }
    const len = Number(req.headers.get("Content-Length") ?? "0");
    if (len > LIMITS.body) return json({ error: `the body is larger than ${LIMITS.body} bytes` }, 413);
    const text = await req.text();
    if (new TextEncoder().encode(text).length > LIMITS.body) return json({ error: `the body is larger than ${LIMITS.body} bytes` }, 413);
    const hb = parseHeartbeat(text);
    if (!hb.ok) return json({ error: hb.error }, hb.status);
    const r = await d.registry.heartbeat(hb.value, ip, now);
    if (!r.ok) return json({ error: r.error }, r.status);
    if (!r.value.listed) return json({ listed: false });
    const id = r.value.id;
    return json({
      listed: true,
      id,
      joinUrl: `${u.origin}/join/${id}`,
      link: `vimp://join/${id}`,
      address: `${ip}:${hb.value.port}`,
      interval: HEARTBEAT_S,
      expiresIn: EXPIRE_S,
    });
  }

  if (path === "/servers") {
    if (req.method !== "GET") return json({ error: "GET the list" }, 405, { Allow: "GET" });
    if (limited("servers", LIMITS.listsPerMin, 60_000)) return tooMany();
    const p = Number(u.searchParams.get("page") ?? "0");
    const per = Number(u.searchParams.get("per") ?? String(LIMITS.perPage));
    if (!Number.isInteger(p) || p < 0 || p > 10_000) return json({ error: "page: a whole number from 0" }, 400, CORS);
    if (!Number.isInteger(per) || per < 1 || per > LIMITS.maxPerPage) return json({ error: `per: 1 to ${LIMITS.maxPerPage}` }, 400, CORS);
    return json(d.registry.list(p, per, now), 200, { ...CORS, "Cache-Control": "public, max-age=15" });
  }

  const m = /^\/join\/([^/]+)$/.exec(path);
  if (m) {
    if (req.method !== "GET") return json({ error: "GET a join link" }, 405, { Allow: "GET" });
    if (limited("join", LIMITS.joinsPerMin, 60_000)) return tooMany();
    const id = m[1].toLowerCase();
    const asJson = u.searchParams.get("format") === "json" || !wantsHtml(req);
    const r = ID_RE.test(id) ? d.registry.join(id, now) : ({ state: "unknown" } as const);
    if (asJson) {
      if (r.state === "listed") {
        const s = r.server;
        return json({ id: s.id, address: s.address, name: s.name, clients: s.clients, maxClients: s.maxClients, protocol: s.protocol, password: s.password }, 200, CORS);
      }
      return json({ id, error: r.state === "offline" ? "offline: the server is not running right now" : "no such server" }, 404, CORS);
    }
    if (r.state !== "listed") {
      const msg = r.state === "offline" ? "This server is not running right now. Try again later." : "There is no server with this link.";
      return html(page("vimp server", `<h1>vimp server</h1><p>${msg}</p>`), 404);
    }
    const s = r.server;
    const name = escapeHtml(plain(s.name));
    const desc = s.description ? `<p>${escapeHtml(s.description)}</p>` : "";
    return html(
      page(
        `${plain(s.name)} - vimp`,
        `<h1>${name}</h1>${desc}<p>${s.clients} / ${s.maxClients} players${s.gametype ? " · " + escapeHtml(s.gametype) : ""}</p>
<p><a class="b" href="vimp://join/${s.id}">Open in the vimp launcher</a></p>
<p>Nothing happens? Start the vimp launcher once (it sets up vimp:// links), or paste <code>vimp://join/${s.id}</code> into its search box.</p>`,
      ),
    );
  }

  return json({ error: "not found" }, 404);
}
