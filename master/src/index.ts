// The Cloudflare side: a Worker that hands every request to one Durable Object (`Registry`),
// which keeps the live list in memory and the listing keys and join ids in its SQLite storage.
// One object holds a few thousand servers easily (a heartbeat is a map write).

import { DurableObject } from "cloudflare:workers";
import { handle, json, RateLimiter, Registry, type Store } from "./core";

export interface Env {
  REGISTRY: DurableObjectNamespace<RegistryObject>;
  /** "1": private and loopback callers may list (local testing with `wrangler dev` only). */
  ALLOW_PRIVATE_IPS?: string;
}

class SqlStore implements Store {
  constructor(private sql: SqlStorage) {
    sql.exec(`CREATE TABLE IF NOT EXISTS keys (hash TEXT PRIMARY KEY, created INTEGER NOT NULL)`);
    sql.exec(`CREATE TABLE IF NOT EXISTS slots (id TEXT PRIMARY KEY, key_hash TEXT NOT NULL, port INTEGER NOT NULL, created INTEGER NOT NULL, UNIQUE (key_hash, port))`);
  }
  hasKey(hash: string) {
    return this.sql.exec(`SELECT 1 FROM keys WHERE hash = ?`, hash).toArray().length > 0;
  }
  addKey(hash: string, now: number) {
    this.sql.exec(`INSERT OR IGNORE INTO keys (hash, created) VALUES (?, ?)`, hash, now);
  }
  slotId(keyHash: string, port: number) {
    const r = this.sql.exec<{ id: string }>(`SELECT id FROM slots WHERE key_hash = ? AND port = ?`, keyHash, port).toArray();
    return r.length ? r[0].id : null;
  }
  slotCount(keyHash: string) {
    return this.sql.exec<{ n: number }>(`SELECT COUNT(*) AS n FROM slots WHERE key_hash = ?`, keyHash).one().n;
  }
  slot(id: string) {
    const r = this.sql.exec<{ key_hash: string; port: number }>(`SELECT key_hash, port FROM slots WHERE id = ?`, id).toArray();
    return r.length ? { keyHash: r[0].key_hash, port: r[0].port } : null;
  }
  addSlot(id: string, keyHash: string, port: number, now: number) {
    this.sql.exec(`INSERT INTO slots (id, key_hash, port, created) VALUES (?, ?, ?, ?)`, id, keyHash, port, now);
  }
}

export class RegistryObject extends DurableObject<Env> {
  private registry: Registry;
  private limiter = new RateLimiter();
  private salt = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.registry = new Registry(new SqlStore(ctx.storage.sql));
  }

  async fetch(req: Request): Promise<Response> {
    try {
      return await handle(req, { registry: this.registry, limiter: this.limiter, salt: this.salt, now: Date.now, allowPrivate: this.env.ALLOW_PRIVATE_IPS === "1" });
    } catch {
      // No details: they could hold a caller's data.
      return json({ error: "internal error" }, 500);
    }
  }
}

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const stub = env.REGISTRY.get(env.REGISTRY.idFromName("global"));
    return stub.fetch(req);
  },
} satisfies ExportedHandler<Env>;
