# vimp master list

The public server list behind the launcher's Internet tab, the way FiveM's works: servers send a
heartbeat, the launcher reads the list, then asks each server itself for its status and ping
(UDP). A Cloudflare Worker with one Durable Object; free plan, always on.

## Deploy

Needs Node 20+ and a Cloudflare account.

```sh
cd master
npm install
npx wrangler login      # once: opens the browser to sign in to Cloudflare
npx wrangler deploy
```

`wrangler deploy` prints the address, `https://vimp-master.<your-subdomain>.workers.dev`. Put it in
`DEFAULT_MASTER` in `crates/vimp-proto/src/master.rs` (the default for servers and the launcher) and
rebuild. Until then, servers can set `sv_master "<url>"` and players `master_url = <url>` in
vimp-launcher.ini.

There is no KV namespace or secret to make: the Durable Object (SQLite, on the free plan) is set up
by the migration in `wrangler.jsonc`.

## Routes

| Route | What |
|---|---|
| `GET /` | A page with a "Get a listing key" button. |
| `POST /keys` | A new listing key, `{"key":"vimp_..."}` (3 a day per address). Shown once; only its SHA-256 is stored. |
| `POST /heartbeat` | A server's details, JSON: `key`, `port`, `name`, `description`, `tags`, `gametype`, `icon`, `banner`, `clients`, `maxClients`, `protocol`, `locale`, `version`, `password`; `{"key","port","bye":true}` unlists. Answers `{id, joinUrl, link, address, interval, expiresIn}`. |
| `GET /servers?page=0&per=100` | The list, most players first: `{page, per, total, pages, servers: [{id, address, name, ...}]}`. CORS open. |
| `GET /join/<id>` | JSON `{id, address, name, ...}` (404 if offline or unknown); browsers get a page with an "Open in the vimp launcher" (`vimp://join/<id>`) button. |

- A heartbeat every 60 s keeps a server listed; 3 minutes without one and it is gone.
- The listed address is the heartbeat's own source IP (IPv4, public) and the reported port, never
  an address from the body.
- A Worker cannot send UDP, so a server is not checked here: the launcher's status query is the
  check (a server that does not answer shows as not answering).
- A join id (`5ar4hhx`) belongs to a key and port, so it stays the same across restarts and IP
  changes.
- Limits: 4 servers listed at once per key (8 ports ever), 8 per address, 5000 in all; requests a
  minute per address: 20 heartbeats, 30 list reads, 60 join lookups. Every field is checked, cut to
  size and stripped of control characters; bodies are at most 4 KB.

## Privacy

A listed server's IP is public (it is how players join, as on FiveM). Nothing else is kept: rate
limits count a salted hash of the caller's address, in memory only; nothing is logged
(`observability` is off in `wrangler.jsonc`), and no player address is stored.

## Free plan limits

Workers Free allows 100,000 requests a day (Worker and Durable Object each). A server's heartbeat
is 1,440 requests a day, so the free plan holds about 50 servers listed all day plus the
launchers' list reads. Workers Paid ($5 a month) allows 10 million. `HEARTBEAT_S` and `EXPIRE_S`
in `src/core.ts` stretch the interval if needed (servers use the `interval` the master answers).

## Develop

```sh
npm test                 # vitest: validation, keys, expiry, paging, join ids
npx tsc --noEmit
npm run dev              # wrangler dev on http://127.0.0.1:8787, private addresses allowed
```
