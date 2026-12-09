import { describe, expect, it } from "vitest";
import {
  clean,
  EXPIRE_S,
  handle,
  ID_RE,
  LIMITS,
  MemoryStore,
  parseHeartbeat,
  publicIpv4,
  RateLimiter,
  Registry,
  type Deps,
} from "../src/core";

const ORIGIN = "https://master.example";

function setup() {
  let t = 1_700_000_000_000;
  const store = new MemoryStore();
  const d: Deps = { registry: new Registry(store), limiter: new RateLimiter(), salt: "test", now: () => t, allowPrivate: false };
  const call = (method: string, path: string, opts: { ip?: string; body?: unknown; accept?: string; origin?: string } = {}) => {
    const headers: Record<string, string> = { "CF-Connecting-IP": opts.ip ?? "203.0.113.10" };
    if (opts.accept) headers.Accept = opts.accept;
    if (opts.origin) headers.Origin = opts.origin;
    const body = opts.body === undefined ? undefined : typeof opts.body === "string" ? opts.body : JSON.stringify(opts.body);
    return handle(new Request(ORIGIN + path, { method, headers, body }), d);
  };
  const key = async (ip = "198.51.100.1") => ((await (await call("POST", "/keys", { ip })).json()) as { key: string }).key;
  return { d, store, call, key, advance: (s: number) => (t += s * 1000), now: () => t };
}

const info = (over: Record<string, unknown> = {}) => ({ port: 30120, name: "Vice Nights", description: "Races", tags: ["racing", "eu"], gametype: "Racing", clients: 3, maxClients: 32, protocol: 7, locale: "en-US", version: "0.1.0", ...over });

describe("heartbeat validation", () => {
  const k = "vimp_" + "a".repeat(43);
  it("accepts a full heartbeat and cleans it", () => {
    const r = parseHeartbeat(JSON.stringify({ key: k, ...info({ name: " ^1Vice\u0000 \u202Enights\n", tags: "a, b,,A, c,d", icon: "https://example.com/i.png" }) }));
    expect(r.ok).toBe(true);
    if (!r.ok) return;
    expect(r.value.info.name).toBe("^1Vice nights");
    expect(r.value.info.tags).toEqual(["a", "b", "c", "d"]);
    expect(r.value.info.icon).toBe("https://example.com/i.png");
  });
  it("refuses bad fields", () => {
    const bad = (o: Record<string, unknown>) => parseHeartbeat(JSON.stringify({ key: k, ...info(), ...o }));
    expect(bad({ key: "nope" }).ok).toBe(false);
    expect(bad({ port: 0 }).ok).toBe(false);
    expect(bad({ port: 70000 }).ok).toBe(false);
    expect(bad({ port: "30120" }).ok).toBe(false);
    expect(bad({ name: "" }).ok).toBe(false);
    expect(bad({ name: "\u0001\u0002" }).ok).toBe(false);
    expect(bad({ name: 5 }).ok).toBe(false);
    expect(bad({ maxClients: 0 }).ok).toBe(false);
    expect(bad({ clients: -1 }).ok).toBe(false);
    expect(bad({ protocol: 1.5 }).ok).toBe(false);
    expect(bad({ icon: "javascript:alert(1)" }).ok).toBe(false);
    expect(bad({ banner: "file:///c:/x.png" }).ok).toBe(false);
    expect(bad({ locale: "<script>" }).ok).toBe(false);
    expect(bad({ tags: [1, 2] }).ok).toBe(false);
    expect(bad({ password: "yes" }).ok).toBe(false);
    expect(parseHeartbeat("not json").ok).toBe(false);
    expect(parseHeartbeat("[1]").ok).toBe(false);
  });
  it("cuts long values and caps players at the maximum", () => {
    const r = parseHeartbeat(JSON.stringify({ key: k, ...info({ name: "x".repeat(100), description: "y".repeat(400), tags: Array(20).fill(0).map((_, i) => "t" + i), clients: 50, maxClients: 8 }) }));
    expect(r.ok).toBe(true);
    if (!r.ok) return;
    expect(r.value.info.name.length).toBe(LIMITS.name);
    expect(r.value.info.description.length).toBe(LIMITS.description);
    expect(r.value.info.tags.length).toBe(LIMITS.tags);
    expect(r.value.info.clients).toBe(8);
    // Hugely long input is refused, not cut.
    expect(parseHeartbeat(JSON.stringify({ key: k, ...info({ name: "x".repeat(5000) }) })).ok).toBe(false);
  });
  it("strips control and direction characters", () => {
    expect(clean("a\u0007b\u200Bc\u2066d\r\ne", 64)).toBe("a b c d e");
  });
  it("knows public IPv4 addresses", () => {
    expect(publicIpv4("203.0.113.10")).toBe(true);
    for (const ip of ["10.0.0.1", "127.0.0.1", "192.168.1.2", "172.16.0.1", "100.64.0.1", "169.254.1.1", "0.0.0.0", "224.0.0.1", "2001:db8::1", "1.2.3", "300.1.1.1", ""]) {
      expect(publicIpv4(ip), ip).toBe(false);
    }
    expect(publicIpv4("127.0.0.1", true)).toBe(true);
    expect(publicIpv4("::1", true)).toBe(false);
  });
});

describe("keys", () => {
  it("are made, hashed and rate limited per address", async () => {
    const { call, store } = setup();
    const r = await call("POST", "/keys", { ip: "198.51.100.1" });
    expect(r.status).toBe(201);
    const { key } = (await r.json()) as { key: string };
    expect(key).toMatch(/^vimp_[A-Za-z0-9_-]{43}$/);
    // Only the hash is kept.
    expect([...store.keys.keys()].some((h) => h.includes(key) || key.includes(h))).toBe(false);
    expect([...store.keys.keys()][0]).toMatch(/^[0-9a-f]{64}$/);
    for (let i = 1; i < LIMITS.keysPerIpDay; i++) expect((await call("POST", "/keys", { ip: "198.51.100.1" })).status).toBe(201);
    expect((await call("POST", "/keys", { ip: "198.51.100.1" })).status).toBe(429);
    expect((await call("POST", "/keys", { ip: "198.51.100.2" })).status).toBe(201);
    expect((await call("GET", "/keys")).status).toBe(405);
  });
  it("refuse other sites' forms and show the key to a browser", async () => {
    const { call } = setup();
    expect((await call("POST", "/keys", { origin: "https://evil.example" })).status).toBe(403);
    const r = await call("POST", "/keys", { origin: ORIGIN, accept: "text/html" });
    expect(r.status).toBe(200);
    expect(r.headers.get("Content-Security-Policy")).toContain("default-src 'none'");
    expect(await r.text()).toMatch(/vimp_[A-Za-z0-9_-]{43}/);
  });
  it("are needed to list", async () => {
    const { call } = setup();
    const r = await call("POST", "/heartbeat", { body: { key: "vimp_" + "b".repeat(43), ...info() } });
    expect(r.status).toBe(401);
    expect((await call("GET", "/servers").then((r) => r.json())) as { total: number }).toMatchObject({ total: 0 });
  });
  it("list a few servers each", async () => {
    const { call, key } = setup();
    const k = await key();
    for (let i = 0; i < LIMITS.livePerKey; i++) {
      expect((await call("POST", "/heartbeat", { ip: `203.0.113.${i + 1}`, body: { key: k, ...info({ port: 30120 + i }) } })).status).toBe(200);
    }
    const r = await call("POST", "/heartbeat", { ip: "203.0.113.99", body: { key: k, ...info({ port: 31000 }) } });
    expect(r.status).toBe(403);
  });
});

describe("heartbeats, expiry and the list", () => {
  it("list the caller's address, refresh, and expire", async () => {
    const { call, key, advance } = setup();
    const k = await key();
    const r = await call("POST", "/heartbeat", { ip: "203.0.113.10", body: { key: k, ...info(), address: "1.1.1.1" } });
    expect(r.status).toBe(200);
    const j = (await r.json()) as { id: string; joinUrl: string; link: string; address: string; interval: number };
    expect(j.id).toMatch(ID_RE);
    expect(j.joinUrl).toBe(`${ORIGIN}/join/${j.id}`);
    expect(j.link).toBe(`vimp://join/${j.id}`);
    expect(j.address).toBe("203.0.113.10:30120");
    expect(j.interval).toBe(60);
    const list = async () => (await (await call("GET", "/servers", { ip: "198.51.100.50" })).json()) as { total: number; servers: { id: string; address: string; clients: number; lastSeen: number }[] };
    let l = await list();
    expect(l.total).toBe(1);
    expect(l.servers[0]).toMatchObject({ id: j.id, address: "203.0.113.10:30120", name: "Vice Nights", tags: ["racing", "eu"], protocol: 7, locale: "en-US" });
    // Too soon again: refused; a minute later: refreshed, same id.
    expect((await call("POST", "/heartbeat", { body: { key: k, ...info() } })).status).toBe(429);
    advance(60);
    const again = (await (await call("POST", "/heartbeat", { ip: "203.0.113.11", body: { key: k, ...info({ clients: 5 }) } })).json()) as { id: string };
    expect(again.id).toBe(j.id);
    l = await list();
    expect(l.servers[0]).toMatchObject({ address: "203.0.113.11:30120", clients: 5 }); // a new address (dynamic IP) moves the listing
    // No heartbeat for EXPIRE_S: gone from the list, but the join id stays known.
    advance(EXPIRE_S - 1);
    expect((await list()).total).toBe(1);
    advance(1);
    expect((await list()).total).toBe(0);
    const join = await call("GET", `/join/${j.id}`);
    expect(join.status).toBe(404);
    expect(await join.json()).toMatchObject({ error: expect.stringContaining("offline") });
    // Back: the same id again.
    const back = (await (await call("POST", "/heartbeat", { body: { key: k, ...info() } })).json()) as { id: string };
    expect(back.id).toBe(j.id);
  });
  it("unlists on bye", async () => {
    const { call, key } = setup();
    const k = await key();
    await call("POST", "/heartbeat", { body: { key: k, ...info() } });
    const r = await call("POST", "/heartbeat", { body: { key: k, port: 30120, bye: true } });
    expect(await r.json()).toEqual({ listed: false });
    expect(((await (await call("GET", "/servers")).json()) as { total: number }).total).toBe(0);
  });
  it("refuses IPv6 and private callers, and big bodies", async () => {
    const { call, key } = setup();
    const k = await key();
    expect((await call("POST", "/heartbeat", { ip: "2001:db8::1", body: { key: k, ...info() } })).status).toBe(400);
    expect((await call("POST", "/heartbeat", { ip: "192.168.1.5", body: { key: k, ...info() } })).status).toBe(400);
    expect((await call("POST", "/heartbeat", { body: JSON.stringify({ key: k, ...info(), pad: "x".repeat(5000) }) })).status).toBe(413);
  });
  it("pages, most players first", async () => {
    const { call, key, d } = setup();
    d.allowPrivate = true;
    for (let i = 0; i < 25; i++) {
      const k = await key(`198.51.${i}.1`);
      expect((await call("POST", "/heartbeat", { ip: `10.0.${i}.1`, body: { key: k, ...info({ name: `S${String(i).padStart(2, "0")}`, clients: i % 5 }) } })).status).toBe(200);
    }
    const page = async (p: number, per: number) => (await (await call("GET", `/servers?page=${p}&per=${per}`, { ip: `198.18.0.${p}` })).json()) as { total: number; pages: number; servers: { name: string; clients: number }[] };
    const p0 = await page(0, 10);
    const p1 = await page(1, 10);
    const p2 = await page(2, 10);
    expect([p0.total, p0.pages]).toEqual([25, 3]);
    expect([p0.servers.length, p1.servers.length, p2.servers.length]).toEqual([10, 10, 5]);
    const all = [...p0.servers, ...p1.servers, ...p2.servers];
    expect(new Set(all.map((s) => s.name)).size).toBe(25);
    for (let i = 1; i < all.length; i++) expect(all[i - 1].clients).toBeGreaterThanOrEqual(all[i].clients);
    expect((await page(9, 10)).servers).toEqual([]);
    expect((await call("GET", "/servers?per=500")).status).toBe(400);
    expect((await call("GET", "/servers?page=-1")).status).toBe(400);
    const r = await call("GET", "/servers");
    expect(r.headers.get("Access-Control-Allow-Origin")).toBe("*");
  });
  it("rate limits the list per address", async () => {
    const { call } = setup();
    for (let i = 0; i < LIMITS.listsPerMin; i++) expect((await call("GET", "/servers", { ip: "198.51.100.7" })).status).toBe(200);
    expect((await call("GET", "/servers", { ip: "198.51.100.7" })).status).toBe(429);
    expect((await call("GET", "/servers", { ip: "198.51.100.8" })).status).toBe(200);
  });
});

describe("join ids", () => {
  it("resolve to the address as JSON and a page for browsers", async () => {
    const { call, key } = setup();
    const k = await key();
    const { id } = (await (await call("POST", "/heartbeat", { body: { key: k, ...info({ name: "<b>Vice</b> ^5Nights" }) } })).json()) as { id: string };
    const j = await call("GET", `/join/${id}`);
    expect(j.status).toBe(200);
    expect(await j.json()).toMatchObject({ id, address: "203.0.113.10:30120", name: "<b>Vice</b> ^5Nights" });
    const upper = await call("GET", `/join/${id.toUpperCase()}`);
    expect(upper.status).toBe(200);
    const h = await call("GET", `/join/${id}`, { accept: "text/html,*/*" });
    const text = await h.text();
    expect(h.headers.get("Content-Type")).toContain("text/html");
    expect(text).toContain(`href="vimp://join/${id}"`);
    expect(text).toContain("&lt;b&gt;Vice&lt;/b&gt; Nights");
    expect(text).not.toContain("<b>Vice");
    expect(text).not.toContain("203.0.113.10");
    expect((await call("GET", `/join/${id}?format=json`, { accept: "text/html" })).headers.get("Content-Type")).toContain("json");
    expect((await call("GET", "/join/zzzzzzz")).status).toBe(404);
    expect((await call("GET", "/join/a%2Fb")).status).toBe(404);
    expect((await call("GET", "/join/<script>")).status).toBe(404);
  });
  it("stay with their key and port", async () => {
    const { call, key, advance } = setup();
    const k1 = await key("198.51.100.1");
    const k2 = await key("198.51.100.2");
    const id = async (k: string, port: number, ip: string) => ((await (await call("POST", "/heartbeat", { ip, body: { key: k, ...info({ port }) } })).json()) as { id: string }).id;
    const a = await id(k1, 30120, "203.0.113.1");
    const b = await id(k1, 30121, "203.0.113.1");
    const c = await id(k2, 30120, "203.0.113.2");
    expect(new Set([a, b, c]).size).toBe(3);
    advance(3600);
    expect(await id(k1, 30121, "203.0.113.50")).toBe(b);
  });
});

describe("misc routes", () => {
  it("has a home page, CORS preflight and 404", async () => {
    const { call } = setup();
    const home = await call("GET", "/");
    expect(await home.text()).toContain('action="/keys"');
    expect((await call("OPTIONS", "/servers")).status).toBe(204);
    expect((await call("GET", "/nothing")).status).toBe(404);
    expect((await call("GET", "/heartbeat")).status).toBe(405);
  });
});
