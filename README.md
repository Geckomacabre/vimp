<div align="center">

# 🌐 vimp

**Multiplayer for GTA VI on PC, in the style of FiveM**

Runs on **larp** (the emulator that plays GTA VI's Xbox Series build b99f876b on Windows) as a Script Hook VI plugin

[**⬇️ Download the latest pack**](https://github.com/Geckomacabre/vimp/releases/latest) · free, credit required, not for sale ([licence](LICENSE))

</div>

---

- 🖥️ **Host from your game,** or run a dedicated `vimp-server.exe`. Everyone joins over UDP.
- 📜 **FiveM-style Lua 5.4 resources** with `fxmanifest.lua`, events, exports, commands, state bags and natives by name. Clients download them on join.
- 🚀 **A launcher** that finds servers, starts the game and keeps your pack up to date.
- 🌴 **[VI Menu](https://github.com/Geckomacabre/VIMenu)**, the trainer menu, ships alongside it (**F5**).

> ⚠️ **Early and rough.** GTA VI was never built for multiplayer; everything synced here is put together from the game's own functions.

## 🚦 Status

What was **seen in a real two-player game** is kept apart from what is only written.

| | Feature | State |
|---|---|---|
| ✅ | Hosting and joining | Seen working |
| ✅ | Other players walking and driving | Seen working |
| ✅ | Others' cars: smooth movement, steering, throttle, brake, handbrake | Seen working |
| ✅ | Explosions from others' rockets show and hurt you | Seen working |
| ✅ | Collision with another player's parked bike | Seen working |
| ✅ | Clothes on other players | Seen working: a copy wears its player's outfit (each item read back and put on again until it's on) |
| ✅ | Weapons in other players' hands | Seen working |
| ✅ | Putting a weapon away | Seen working: the copy holsters as its player does (as the story partner's weapons are put away) |
| 🔧 | Others' copies carry every weapon their player carries (`share_loadout = 1`) | Only the first of four was given; now given one at a time (not yet seen) |
| ✅ | The fishing rod, binoculars and the flashlight in other players' hands | Seen working: the copy holds the real item with the game's own grip |
| 🔧 | Using them: binoculars raised, flashlight on/off | New (protocol 15), played but a bit rough with the test ghost; fishing stages are sent but a copy can't start casting yet |
| 🔧 | Jumping | Each jump is sent and the copy is told to jump; not yet seen on screen |
| 🔧 | Running copies | Stopped for a moment and ran on; a copy now keeps its gait through short changes |
| 🔧 | Backpacks and satchels on other players | Only the strap showed; the whole bag is now synced (`bag_sync = 1`, from [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP)), not yet seen |
| 📝 | Point: hold B on foot and your character points (as FiveM's B); the others see it | New (`point_key = B`), not yet seen |
| ❌ | Fishing | Casting and reeling aren't synced yet |
| 🔧 | Standing on another player's moving boat | Knocked you over; fix in release w, the boat can still jerk |
| 🔧 | Another player's car showing twice | Fix in release y (your game uses the car it already has), not yet seen |
| 📝 | Co-op compass: each other player's name, distance, direction and wanted stars above the chat | In the code, not yet confirmed |
| 🧪 | Map blips on other players | New, **off by default** (`friend_blips = 1`) |
| 🧪 | Shared wanted level: everyone's stars are shown; when a friend loses the police, so do you | New, **off by default** (`shared_wanted = 1`); raising a friend's level to yours is not possible yet (no usable native) |
| 📝 | Quick chat (8 lines), teleport to a friend, summon a friend (they must accept) | In the code, not yet confirmed (F7 > Co-op, or `/q`, `/tp`, `/summon`, `/accept`, `/deny`) |
| 🧪 | Shared props: props you spawn show up for everyone | New, **off by default** (`share_props = 1`: vimp looks through the game's objects for ones you spawned near you); VI Menu's prop spawner can also hand its props to vimp directly once it calls `vimp_network_entity(lo, hi, 1)` |
| ❌ | Story co-op: the host's mission, stage and objective marker shown to the others, a cutscene skip vote (more than half skips it in every game) | The sync, the objective blip and the vote are in the code, **off by default** (`story_coop = 1`), but this build has no way yet to read the active mission, the objective or a playing cutscene, or to skip one: they need new larp support. Damage to mission enemies is not shared (the guest's game has no mission enemies) |
| 🧪 | Falls and crouch: a copy falls when its player falls, gets up when they do, crouches with them | New, **off by default** (`stance_sync = 1` on both PCs); crouch is read with a native not yet seen working; no prone |
| 🧪 | Shared NPCs and traffic | Didn't work; reworked in release y, **off by default** (`shared_population = 1` on both PCs) |
| 📝 | Shared NPCs look as in the host's game: each is dressed from the outfit the host's game dressed it from | New (protocol 14, `npc_outfits = 1`), not yet seen; from [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP) |
| 📝 | Police with shared NPCs: the host's police chase a wanted friend too, officers' shots show in both games, a friend standing near a wanted host gets no stars | New (protocol 13+, `police_sync = 1` with `shared_population`), not yet seen; from [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP) |
| 🔧 | Aiming and shooting poses | Copies aim with the game's weapon task and bullets leave the gun, not the chest (protocol 15); played, rough with the test ghost. Damage and deaths beyond explosions in the code, not yet confirmed |
| 📝 | Time and weather following the host | In the code, not yet confirmed |
| 🔧 | Damage from cars | Didn't show on the others' copies (seen 2026-12-08); running a friend over or ramming them now counts as your hit, not yet seen |
| 🔧 | Destroying another player's car | Others' cars were invincible on your screen; with friendly fire on (default) your hits now go to the owner and the car can be wrecked (not yet seen) |
| 📝 | Car lock, doors, windows, tyres, health, looks and switches | In the code, not yet confirmed |
| 📝 | Entering and leaving cars with the game's animations | In the code, not yet confirmed |
| 📝 | Riding as a passenger: others' copies sit in the seat they sit in; F7 > Co-op > "Get in a friend's car" (`/board`) puts you in a free seat of the nearest friend's car | In the code, not yet confirmed |
| 📝 | Car paint (primary, secondary, third colour, paint type) and livery, read with plain natives (no script lock) | New, not yet seen; both players need this build |
| 🧪 | Car paint, parts and styling: a GTA VI car's look is its list of fitted items (130-160), copied whole | **Off by default** (`car_fitted = 1`): reading the list froze the game 0.5-1 s every 3 s while driving; found by [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP) |
| 📝 | Bug reports: F9 saves what your game knows about every player and the nearest NPCs and cars to `home\logs`; `tools\send-logs.ps1` zips your logs with addresses, codes, passwords and paths taken out | New, not yet used in a session |
| ❌ | Plate text, indicators | No way found yet on this build |
| ❌ | Custom streamed assets; HTML NUI | Not possible yet (see NUI-lite) |
| 📝 | Streamer mode (`streamer_mode = 1`): IP addresses, address codes and room codes hidden in chat and menus | Used on a live stream; not every screen checked |

<sub>✅ seen working · 🔧 fixed, waiting for a test · 🐞 seen broken · 🧪 testing, off by default · 📝 in the code, unconfirmed · ❌ not possible yet</sub>

## ⚖️ How vimp compares

These are the other GTA VI PC multiplayer projects listed on [PortWatch](https://portwatch-vi.xyz/mods/#cat=multiplayer), as of 2026-12-10. The other projects' features are taken from their own READMEs; we have not tested them.

| | **vimp** | [Menyoo DX12 Online](https://github.com/joeplenty/menyoo-dx12) | [GotTwoApples](https://github.com/TideOPL/GotTwoApples) | [Kerosene Multi](https://github.com/Satanas1275/Kerosene-multiplayer) | [VI-MP](https://github.com/elaaabozak/VI-SP) | [4 Players Co-op](https://github.com/vyksav/4PlayersCoop) |
|---|---|---|---|---|---|---|
| What it is | FiveM-style multiplayer | Trainer with online co-op | Trainer with co-op (experimental) | Co-op addon for Kerosene | Launcher, lobby and chat | Same-screen co-op with AI clones |
| Players see each other in the world, online | ✅ | ✅ | 🧪 under Testing | ✅ | ❌ not yet | ❌ (online by streaming the screen with Parsec) |
| Players | Server setting, up to 1024 (tested with 2) | 2–16 | Not stated | Not stated | Lobby only | 1–4 on one PC |
| A server of your own (in game or dedicated exe) | ✅ both | Rooms through relays | ✅ both | ❌ outside relay nodes | ✅ lobby server | ❌ |
| Joining without port forwarding | ✅ join codes, NAT punch | ✅ regional relays | ✅ Cloudflare tunnel | ✅ outside relay nodes | — | — |
| Server scripting | ✅ FiveM-style Lua 5.4 resources, sent to players on join | ❌ | ❌ | ❌ | ❌ | ❌ |
| Launcher: server browser, updates | ✅ server browser, auto-update, save import | Installer, updater, public lobbies | Installer | Public lobby list | ✅ launcher, server list | ❌ |
| Clothes and held weapons on other players | ✅ | ✅ | ✅ | ❌ | ❌ | n/a |
| Gadgets (fishing rod, binoculars, flashlight) | ✅ held; using them 🔧 | ❌ not listed | ❌ not listed | ❌ | ❌ | n/a |
| Cars: driving, passengers, paint | ✅ driving; passengers and paint 🔧 | ✅ | ✅ | Car follows its driver | ❌ | ✅ clones drive |
| PvP and damage | 🔧 | ✅ with killfeed | ❌ not listed | Health only | ❌ | Friendly fire off |
| Shared traffic and NPCs | 🧪 off by default | ✅ on by default | 🧪 | ✅ the host's nearest 24 | ❌ | n/a |
| Time, weather, wanted level | 📝 time and weather; 🧪 wanted | ✅ time and weather | ✅ time and weather | ✅ all three | ❌ | n/a |
| Story co-op | 📝 off by default | ✅ | ❌ | ❌ | ❌ | ✅ |
| Works with other Script Hook VI plugins (VI Menu and others) | ✅ | Chains other `dxgi.dll` mods | Not stated (a `dxgi.dll` mod of its own) | Kerosene addons | ❌ | ✅ |
| Bug-report tools | ✅ F9 capture, Send-Logs | ❌ | ❌ | ❌ | ❌ | ❌ |
| Open source | 📝 source available: free, credit required, not for sale ([vimp Licence](LICENSE)) | Partly (core closed; protocol and relay MIT) | ✅ GPL-3.0 | ✅ | ✅ GPL-3.0 | ✅ |
| Runs on | larp (Windows) | larp and other Windows runners | larp | VIctory (Linux) | VI-SP | larp |

**Where vimp leads:**
- It is the only one with server-side scripting: FiveM-style Lua resources, with events, exports, commands and state bags, downloaded by players on join.
- It has a real server, run from your game or as `vimp-server.exe`, and a launcher that finds servers and keeps the pack up to date.
- It is fully open source.
- It syncs more of what other players carry: clothes, weapons and gadgets.
- It runs any Script Hook VI plugin next to it.

**Where vimp is behind (Menyoo DX12 Online):**
- Regional relays, so nobody needs port forwarding or NAT punching.
- Up to 16 players.
- Shared traffic on by default.
- Smoothing that adapts to lag.
- A killfeed, scoreboard and party modes.

These are on our list.

## 🎮 Quick start

1. Download `VIMP-<version>.zip` from [Releases](https://github.com/Geckomacabre/vimp/releases), unpack it to its own folder and start **`vimp-launcher.exe`**.
2. Set your name and game folder in the launcher's settings.
3. **Host**, or pick a server and **Connect**. LAN servers show up by themselves.

Online play starts from the launcher only, as on FiveM: Connect and Host a server hand the game a
one-time session (it expires after 10 minutes and is deleted once read). Started any other way,
or with **Story mode**, the game stays offline.

| Key | In game |
|---|---|
| **F7** | The online menu (only while online): Players, Co-op, Disconnect (or Stop hosting) |
| **T** | Chat (`/command` runs a command; only while online) |
| `/menu`, `/disconnect` | Open the online menu; leave the server (or stop hosting) and go back to story mode |
| `/board` | Get in a free seat of the nearest friend's car (within 15 m) |
| `/tp [name]`, `/summon [name]` | Teleport next to a player, or ask them to come to you (nearest when no name) |
| `/accept`, `/deny` | Answer a summon (30 s) |
| `/skip` | Vote to skip the cutscene (story co-op) |
| `/vimp <command>` | Always vimp's own command (a server resource's command of the same name otherwise goes first only if it is a client resource's) |
| `/q 1`..`/q 8` | Quick chat: Follow me, Wait here, Get in, Need help!, On my way, Go go go, Nice!, Thanks |
| **F5** | VI Menu |

> 🌍 **Over the internet:** forward the host's UDP port **30120**, or have both sides use a rendezvous service, which punches through most home routers. Others connect to your public `ip:port` (or its address code, e.g. `7ZQ3M-0FV8K`). Nothing in the game shows an address or code; a listed server's join link is on its page in the launcher (**Copy link**) and in the log.

Both players need the same protocol. The launcher shows it and updates everything by itself.

### 📡 Host a public server

Public servers are on the launcher's **Internet** tab, as on FiveM:

1. Get a listing key: open the master list's page (`https://vimp-master.<...>.workers.dev`) and
   press **Get a listing key**, or `curl -X POST <master>/keys`. Keep it secret.
2. Put it in `server.cfg`: `sv_licenseKey "vimp_..."` (a game that hosts: the launcher's
   **Settings > Your server > Listing key** with **Internet list** on).
3. Open **UDP 30120** on your router (port forwarding) to the PC that hosts.

The server logs its join link (`https://<master>/join/<id>` and `vimp://join/<id>`; the
launcher's page of a listed server has **Copy link**); anyone can open it to join. `sv_listed 0` keeps a keyed server off the list. Listing makes the server's IP
public, as on FiveM; the launcher's streamer mode still hides it on screen.

## 🛠️ Building

```
cargo build --release
```

| Output | What |
|---|---|
| `target\release\vimp.dll` | The plugin: copy it to Script Hook VI's `scripts` folder as `vimp.asi` (and `server.cfg` + `resources\` to `scripts\vimp-server\` for hosting) |
| `target\release\vimp-server.exe` | Dedicated server (`vimp-server +exec server.cfg`) |
| `target\release\vimp-launcher.exe` | The launcher |
| `target\release\vimp-ghost.exe` | A test player (see Testing) |

larp needs Script Hook VI on (`LARP_SHVI=1`). vimp writes `vimp.ini` beside itself on first run.

<details>
<summary><b>🗂️ Repository layout</b></summary>

| Path | What |
|---|---|
| `crates/vimp-proto` | The wire protocol: versioned messages, player/entity/vehicle state, state bags, resources, join codes |
| `crates/vimp-net` | UDP transport (reliable and sequenced channels, fragmentation, resends, timeouts) and the rendezvous service |
| `crates/vimp-script` | The Lua runtime with FiveM's API, manifests, NUI-lite pages |
| `crates/vimp-server` | The server: join handshake, snapshots, events, state bags, entity ownership, `server.cfg`, ACEs; `vimp-server.exe` |
| `crates/vimp-client` | The game-independent client: sync, interpolation, vehicles, appearance, overlay UI, scripts; a stub game for tests; `vimp-ghost.exe` |
| `crates/vimp-asi` | `vimp.asi`: the client and listen server inside larp, on Script Hook VI natives |
| `crates/vimp-launcher` | `vimp-launcher.exe` (server browser, game start, pack updates) and `vimp-pack.exe` (release builder) |
| `resources/` | Default resources (original code): spawnmanager, mapmanager, sessionmanager, chat, playernames, playerblips, races, basic-gamemode, hardcap, rconlog, example |
| `server.cfg` | The default server config |
| `vimenu/vimenu.asi` | A build of **VI Menu**, the trainer menu that ships in the pack beside vimp (F5 opens it; a controller can drive the open menu if `ControllerDrivesMenu=1` is set in `vimenu.ini`). Its source: [github.com/Geckomacabre/VIMenu](https://github.com/Geckomacabre/VIMenu) |

</details>

<details>
<summary><b>🧪 Testing</b></summary>

`cargo test --workspace` runs everything offline: a loopback test with a real server and
simulated clients over UDP (`crates/vimp-client/tests/loopback.rs`), the default resources with
two and three clients, Lua API tests, and protocol fuzz and round-trip tests.

In game, with one PC:

- **vimp-ghost** joins as a second player without a game. With `--follow NAME` it replays that
  player's movement, car (steering and pedals included), clothes and car detail a few seconds
  behind, so you can watch yourself as others see you.
  `vimp-ghost [--server 127.0.0.1:30120] [--name Ghost] [--follow NAME] [--delay 8] [--password X] [--circle x,y,z] [--log FILE]`
  (`--circle` drives a car in a circle instead).
- **Traces:** `VIMP_CAR_TRACE=<file>` and `VIMP_PED_TRACE=<file>` write a per-tick CSV of
  others' cars and peds (where they should be against where they are).
- larp's log has vimp's lines (`vimp:` and `vimp server:`), with sync numbers every 15 s
  (`vimp: net:`, `vimp: tick:`).

Two larp instances on one PC also work: host from the launcher, then start a second launcher
with another name (or `vimp-ghost`) and connect to `127.0.0.1:30120`. Tests and tools start a
session without the launcher the same way it does: write a session file
(`vimp_proto::session::encode`) and set `VIMP_SESSION` (its token) and `VIMP_SESSION_FILE`
(its path); `vimp-ghost --session FILE --token TOKEN` reads one too.

</details>

<details>
<summary><b>⚙️ How it works</b></summary>

- **Server and clients.** One process is the server (a hosting player's game runs it on its
  own thread, or `vimp-server.exe`); everyone, the host included, is a client.
- **Joining.** `Hello` (protocol, name, password) -> scripts' `playerConnecting` (deferrals) ->
  `Welcome` with the client resources and their SHA-256 hashes -> the client downloads what it
  lacks, checks each file and the whole set -> the world (players, state bags, entities).
- **Players.** Each client sends its ped's state 20 times a second on a fixed schedule. Others
  are shown 100 ms in the past along an interpolation buffer (more for a player whose updates
  arrive late). On foot they are moved by the game's own movement tasks (walk, run, sprint),
  stepping up a gait to catch up when behind and teleported only when far off; jumps are
  replayed. Getting in and out of cars uses the game's enter and leave tasks.
- **Cars.** The owner sends position, rotation, velocity, turn rate, steering and pedals. Copies
  follow a network blender like GTA V's: the driver's velocity plus a gradual correction toward
  where the car should be, with a warp only past a limit that allows for speed. The front wheels
  and pedals are set through the game's own vehicle controls.
- **Car detail** (after RageCoop's design). Every update carries the car's switches with a mask
  of those the owner's game could read; about twice a second the owner sends the rest (looks,
  lock, damage, health), each field only when readable. Copies change only where something
  differs from what was last applied. The server keeps each car's last detail for late joiners.
- **Car looks.** GTA VI styles cars with recipes (joaat hashes), one per look category. The
  categories synced are those in the game's scripts: `PAINT1_COLOUR`, `PAINT2_COLOUR`,
  `PAINT3_COLOUR`, `PAINT1_TYPE`, `LIVERY`. The owner reads the recipe in each category; copies
  swap theirs to match (`crates/vimp-asi/src/carlook.rs`). Each change is read back two seconds
  later, made again a few times if it did not take, and logged.
- **Entities.** Networked cars, peds and objects have server net ids and one owner who simulates
  and streams them. A car's driver owns it; an entity whose owner left goes to the nearest
  player; a far owner hands it to a much nearer one. When another player gets into a car your
  game already has (a parked car, the protagonist's own: the same model within 5 m of where it
  was networked, nobody at its wheel), your game uses that car for theirs instead of making a
  copy on top of it (new, not yet seen in a two-player game).
- **Shared NPCs and traffic** (**off by default**, `shared_population = 1` on both PCs; not yet
  seen working, see Status). Of two players within 85 m who both have it on, one game is the
  population host. Its sync area is 85 m around the point halfway between them, where its game
  has its own population. Ten times a second it picks up to 12 cars and 12 peds there (a car's
  driver comes with it and counts as one of the peds), keeping those already shared so the set does not churn, and streams them; the
  other game shows them as copies, turns its own density to 0 and removes its ambient peds and
  cars in the area. In the 2026-12-08 session (the earlier design, on by default) each game
  still had its own traffic.
- **Combat** (FiveM's model). The shooter's game decides hits on a copy and sends the damage to
  the owner, who applies it; copies follow their owner's health and death. Shots are replayed as
  visual bullets.
- **Appearance.** Each client reads its player's worn items every second and sends them when
  they change. A copy is dressed the way the game's scripts dress a ped (an appearance request,
  each item with a slot, then applied). A moment later the copy's own worn list is read back
  and compared item by item; anything missing (shoes) and the look is put on again, up to four
  passes while each one helps, and one log line says how it ended
  (`dressed a player's ped: 12 of 12 items on (pass 2)`, or which items are still missing). A
  list that reads back complete does not prove every item is drawn. (Until release w an item
  was skipped when `_0x8822848B713C385E` gave 0 for it; that native knows only items the model
  has loaded, which left a fresh copy naked.)
- **Time and weather** (FiveM's vSync idea). One source (the host's game, or the server's own
  clock) and everyone follows: clocks are corrected when a game minute off, new weather comes
  in over a transition.
- **Scripts.** Server resources run on the server, client resources in each game. Net events
  carry MessagePack arguments; only `RegisterNetEvent`ed names are taken from the network.

</details>

<details>
<summary><b>🚀 Launcher and pack updates</b></summary>

`vimp-launcher.exe` sits in the pack folder beside `play.bat`. It keeps its settings,
favourites and recent servers in `vimp-launcher.ini`; passwords are not saved.

- **Home:** over a darkened GTA VI scene: Play (the server list), the last server joined, Favourites,
  History and Direct connect, the top servers (a big card and a strip to pick one), a featured
  server, Host a server, Story mode (the game without joining or hosting), Saves, Settings and a
  news column (the newest release's notes).
- **Servers:** a dense list (name, description, tags, players) with Favourites and History tabs,
  featured servers beside it, a search box (type `>` and an address or code, then Enter, to
  connect) and a Filter menu: hide empty, full or locked servers, same protocol only, all /
  internet / LAN, and the tags with how many servers have each (click to filter); a sort by
  players, ping or name. Servers come from the master list (read once a minute; each server is
  then asked for its status by the launcher itself, so a listed server that does not answer
  shows as not answering), optionally a rendezvous service's public list, the LAN (a status
  broadcast on UDP 30120-30123), favourites, history and direct connect (`ip:port`, an address
  code, a room code or a join link). Names keep their `^0`-`^9` colours. A server's page
  has Connect, its join code, its details, resources and players. Another protocol can't be
  joined.
- **Streamer mode** (Settings): no IP address, address code or room code is shown anywhere in the
  launcher ("hidden" instead, typed addresses masked).
- **Connect / Host** checks the pack, then starts `play.ps1` with the launcher's settings and a
  one-time session (`%TEMP%imp-sessions`, passed as `VIMP_SESSION` and `VIMP_SESSION_FILE`:
  a random token, an expiry and the server to join or the server to host). The game reads it
  once and deletes it; without one it stays in story mode. **Story mode** starts the game with
  no session. A connecting screen follows the steps (server, pack, game start, join) and can be
  cancelled while the server is asked.
- **Join links:** `vimp://join/<id>` opens the launcher and connects (the scheme is registered
  for the current user at the first start); a pasted `https://<master>/join/<id>` works in the
  search box (`>`) and Direct connect. A listed server's page has **Copy link**.
- **Master list** (Settings): `master_url` in `vimp-launcher.ini`, empty for vimp's.
- **Rendezvous service:** the launcher's own setting, or else the pack's `vimp.ini`
  `rendezvous`. With **Settings > Internet list** on, its public list is read too; with **when I
  host, put my server on the internet list** on, your hosted game is listed (master list with a
  listing key, rendezvous list with a service).
- **Settings > Your server:** the name, description, tags, game mode, icon, banner and most
  players the browser shows when you host, a password, **Internet list** (listed or unlisted)
  and the master list's listing key, with a preview row. They reach the game in the host session
  and override vimp.ini's `server_*` keys and the listen server's server.cfg.
- **Status query:** Quake/FiveM style `getinfo` on the server's port, answered with hostname,
  players, protocol and whether a password is needed. The launcher pads its question to 1200
  bytes; newer servers then add the browser's details (`desc`, `tags`, `gametype`, `icon`,
  `banner`, `players`, `mods`) as far as they fit. An answer is never larger than its question,
  so older launchers (240 bytes) get the short answer and older servers still answer.
- `vimp-launcher.exe --demo` shows invented servers (no pack needed; nothing is started, asked
  or saved); `--shot <file.png>` draws the demo off-screen, saves it and closes (`--page`,
  `--select`, `--filter`, `--streamer`, `--connect <step>` pick what is shown).

#### Pack updates

The launcher updates the pack from this repository's latest release, at start and with
**Check for updates**.

- Only in a pack install: a folder with the stamp `vimp-pack.json` and real `larp\` and `shvi\`
  folders. A developer's folder is never touched.
- Each release has `manifest.json` (version, protocol, every file's size and sha256) and one zip
  per component (`launcher`, `pack-scripts`, `larp`, `larp-nvidia`, `larp-fsr`, `larp-d3d12`,
  `shvi-base`, `vimp`, `vimenu`, `source`). Only components with changed files are downloaded.
- Everything is checked against its sha256 before the pack changes; files are swapped all at
  once and put back if anything fails. The launcher replaces itself the same way.
- Player files are never written: `game-dir.txt`, `vimp-launcher.ini`, `home\`, `vimp.ini`,
  `vimenu.ini`, `VIMenu-World.ini`, `vimp-cache\`. An edited `server.cfg` is kept.
- No token is needed: the repository is public. (A token can still be built in with
  `VIMP_UPDATE_TOKEN` or set as `update_token` for a private fork; one GitHub refuses is
  dropped. It is never shown, logged or committed.)
- Publishing: `tools\publish-pack.ps1 -Pack <pack folder> -Version <version>` builds a
  launcher without a token, runs `vimp-pack` (a privacy audit for player files, logs, saves, IP
  addresses and personal paths), writes the release to `dist\release-<version>` and creates
  it with `gh`. `-NoUpload` stops before uploading.

</details>

<details>
<summary><b>📄 vimp.ini reference</b></summary>

Every key can also be set by an environment variable `VIMP_<KEY>` (`VIMP_NAME`, `VIMP_PORT`...),
which wins over the file; `VIMP_INI` points at another file. Joining and hosting are not keys:
they come only from the launcher's session. An old `join` or `host` (or `VIMP_JOIN`,
`VIMP_HOST`) is ignored, with a line in the log saying to use the launcher.

| Key | Default | What |
|---|---|---|
| `name` | player | Your name |
| `password` | | The password of the server you join |
| `port` | 30120 | The UDP port you host on (when the launcher's session has none) |
| `rendezvous` | | `host:port` of a rendezvous service (room codes, hole punching) |
| `license_key` | | When hosting: your master list listing key, used when the launcher has none (empty: the listen server.cfg's `sv_licenseKey`) |
| `master` | | Another master list (https; empty: vimp's) |
| `server_name`, `server_description`, `server_tags`, `server_gametype` | | When hosting: what the server browser shows when the launcher's Your server leaves it empty (empty: the listen server's server.cfg's) |
| `server_icon`, `server_banner` | | When hosting: https addresses of PNG images for the browser |
| `server_max_players` | 0 | When hosting: most players (0: server.cfg's `sv_maxclients`) |
| `menu_key`, `chat_key` | F7, T | The online menu and chat (only while online) |
| `point_key` | B | Hold on foot to point (not while a menu or chat is open, or in a vehicle); others see it. Empty: off |
| `server_cfg` | `vimp-server\server.cfg` | The listen server's config |
| `natives`, `natives_json` | the Script Hook VI folder's `native-names.txt` | Native names (and optional signatures) for scripts |
| `interp_delay_ms`, `send_rate` | 100, 20 | How far in the past others are shown (ms); updates you send a second |
| `adaptive_delay` | 1 | Show a player with late updates further in the past (up to 400 ms) |
| `remote_motion` | tasks | Others on foot: `tasks` (the game's walk/run animations) or `place` (set every frame) |
| `task_interval_ms`, `ped_snap` | 150, 3.0 | How often on-foot tasks are renewed; how far off (m) before a teleport |
| `jumps`, `jump_vz` | 1, 2.5 | Send and show jumps; the upward speed (m/s) that counts as one |
| `stance_sync` | 0 | Send your falls and crouch, and make others' copies fall, get up and crouch with them (testing; both players need it on) |
| `vehicle_motion` | blend | Others' cars: `blend` (network blender), `place` (set every frame) or `steer` (older) |
| `vehicle_snap`, `vehicle_tilt` | 4.0, 1 | How far off (m) before a car warps; follow pitch and roll |
| `vehicle_turn`, `vehicle_steer` | 0.25, 1 | Rotation catch-up per 1/60 s; turn wheels when steering isn't sent |
| `vehicle_details` | 1 | Show others' car looks, switches, damage, lock and health |
| `combat`, `friendly_fire`, `max_shots_per_s` | 1, 1, 20 | Show others' weapons and shots; send your hits; most shots sent a second |
| `shared_population`, `population_priority` | 0, 1 | Share NPCs and traffic (testing; both players need it on); who runs them (highest, then lowest id) |
| `shared_population_radius`, `shared_population_vehicles`, `shared_population_peds` | 85, 12, 12 | The shared area around the point halfway between you; at most this many |
| `population_cleanup` | 1 | Remove your own ambient peds and cars in the shared area while showing someone else's |
| `cull_range` | 400 | Others' entities further than this (m) aren't made in your game (0: all) |
| `appearance`, `appearance_interval_ms` | 1, 1000 | Sync clothes and hair; how often yours are read |
| `share_loadout` | 1 | Others' copies carry every weapon their player carries, not only the one in hand |
| `world_sync` | 1 | Follow the server's time and weather |
| `compass`, `friend_blips` | 1, 0 | Show the others' distance, direction and wanted stars; put a map blip on them (testing) |
| `shared_wanted` | 0 | Lose the police when a friend does (testing) |
| `story_coop` | 0 | Send your mission, stage and objective, show the others', count cutscene skip votes (`/skip`); waiting on larp support |
| `share_props` | 0 | Share the props you spawn (mission-entity objects within 60 m that vimp did not make, not attached); testing |

</details>

<details>
<summary><b>🖧 server.cfg reference</b></summary>

FiveM's console syntax. vimp understands:

- `endpoint_add_udp`, `sv_hostname`, `sv_maxclients`, `sv_password`, `rcon_password`
- `sv_friendlyFire 0|1` (default 1), `sv_population 0|1` (1), `sv_populationRange <m>` (85)
- Time and weather: `sv_worldSync host|server|off` (host), `sv_weather <type>`,
  `sv_time <h>[:<m>]`, `sv_freezeTime 0|1`, `sv_clockMsPerMinute <ms>` (2000),
  `sv_weatherTransition <s>` (15)
- The master list: `sv_licenseKey "<key>"` (listed while set), `sv_listed 0|1`, `sv_master
  "<https address>"` (empty: vimp's), `sets locale "en-US"`; see [master/README.md](master/README.md)
- `sv_rendezvous <host:port>`, `sv_public 0|1`
- The server browser's details: `sv_projectDesc "<text>"` (or `sv_description`), `sets tags "a,
  b"` (or `sv_tags`), `sets gametype <mode>` (or `sv_gametype`), `sv_icon "<https PNG address>"`,
  `sets banner_detail "<https PNG address>"` (or `sv_banner`; quote addresses, as `//` starts a
  comment), with `sv_hostname` (`^1`-`^9`
  colour codes work) and `sv_maxclients`. `sets` convars set later at the console count too.
- `set`/`sets`/`setr` (convars; `setr` ones reach clients), `ensure`/`start`/`stop`/`restart`,
  `exec`, `add_ace`/`remove_ace`/`add_principal`/`remove_principal`

Resources are found under `resources\` beside the cfg, `[category]` folders included. The
console (and rcon) also has `status`, `say`, `kick <id> [reason]`, `refresh`, `resources`,
`world`, `world_weather <type> [s]` (SUNNY, OVERCAST, FOG, RAIN, DRIZZLE, SHOWER, THUNDER,
HURRICANE, or a hash), `world_time <h> [m] [s]`, `world_freeze [0|1]`, and every command scripts
register. The dedicated server reads commands on standard input; `quit` stops it.

**Rendezvous service (the internet list):** `vimp-server --rendezvous 0.0.0.0:30199` on any
machine with a public IP (UDP 30199 open) hands out six-letter room codes, punches through NATs
and keeps the opt-in public list. None is run for you.

- Hosts register with `rv register <secret>` (`... public` to be listed) and say it again every
  20 s as a heartbeat; a room not heard from for 60 s is dropped, so a closed server leaves the
  list within a minute. At most three listed rooms per IP address.
- Browsers ask for `rv list <page>` (padded, 20 rooms a page) and then ask each host for its
  status directly, so the list itself holds only room codes and addresses.
- Point hosts and players at it with `sv_rendezvous` / `sv_public 1` (dedicated server),
  `rendezvous` in `vimp.ini`, or the launcher's Settings (Internet list lists a hosted game).

</details>

<details>
<summary><b>📜 Scripting (FiveM API)</b></summary>

- **Manifests:** `fx_version`, `game 'gta6'` (or `common`; `gta5`/`rdr3` resources are refused),
  `client_script(s)`, `server_script(s)`, `shared_script(s)` (globs, `@resource/file`), `file(s)`,
  `dependency`/`dependencies`, any metadata, `nui_page` (NUI-lite).
- **Runtime:** `Citizen.CreateThread/Wait/SetTimeout/CreateThreadNow/Await`, `promise`, events
  (`AddEventHandler`, `RegisterNetEvent`, `TriggerEvent`, `TriggerServerEvent`,
  `TriggerClientEvent`, latent variants, `CancelEvent`), `source`, exports, `RegisterCommand`
  (ACE-restricted), `ExecuteCommand`, state bags (`GlobalState`, `Player(id).state`,
  `Entity(h).state`, `LocalPlayer.state`, change handlers), `json`, `vector2/3/4`,
  `GetHashKey`, `GetModelKey` (GTA VI's 64-bit model key), resource functions, and the usual
  lifecycle events (`onResourceStart/Stop`, `playerConnecting` with deferrals, `playerJoining`,
  `playerDropped`, `chatMessage`).
- **Server:** players (`GetPlayers`, `GetPlayerName`, `GetPlayerPed`, `GetPlayerIdentifiers`,
  `DropPlayer`...), convars, networked `CreateVehicle/CreatePed/CreateObject`, `DeleteEntity`,
  entity position/heading/model/velocity, `NetworkGetEntityOwner`, `GetAllVehicles/Peds/Objects`,
  `IsPlayerAceAllowed`, and world sync (`SetWorldWeather`, `GetWorldWeather`, `SetWorldClock`,
  `GetWorldClock`, `FreezeWorldClock`, `IsWorldClockFrozen`, `GetWorldSyncSource`).
- **Client:** `PlayerPedId`, `PlayerId` (server ids everywhere), `GetActivePlayers`, net id
  conversions, networked entity creation (GTA VI creates entities a few ticks later), `GetConvar`,
  and **every native by name**: an undefined global such as `GetEntityCoords` calls
  `GET_ENTITY_COORDS` from `native-names.txt`. `Citizen.InvokeNative` takes a hash or a name.
  GTA VI entity references are two cells (`Citizen.Entity(h)`).
- **Sandbox:** client resources come from servers, so they get no `io`, no `os` beyond time and
  dates, no binary chunks, 256 MiB of memory and a 3 s limit per call.

#### NUI-lite

FiveM's NUI is HTML in an embedded browser; larp has none, so `ui_page` is reported and
ignored. Instead a resource can declare `nui_page 'page.lua'`, a Lua page that draws rows in the
overlay's side panel:

- Client script side (FiveM's API): `SendNUIMessage`, `RegisterNUICallback`, `SetNuiFocus`,
  `IsNuiFocused`.
- Page side: `OnMessage(msg)`, `OnKey(key)` (arrows, enter, back, escape, tab, space or a
  character while focused), `Render(rows)` (`{text=, value=, tone=, selected=, head=, title=,
  rule=}`), `PostCallback(name, data)`, `SetFocus(on)`.

</details>

## 🚧 Known gaps vs FiveM

- **Not built yet:** routing buckets, `PerformHttpRequest`, JS or C# runtimes, streamed assets (`stream/`) and txAdmin.
- **No server-side natives** beyond those listed, since the server has no game.
- **Identifiers aren't accounts:** `license:` is a hash of the player's name, so use passwords and ACEs.
- **Paused games drop out:** a paused game (pause menu, loading) doesn't tick, and after 10 s the server drops it.
- **No host migration:** a hosting player is also the server, so if they leave the session ends.

## 🙏 Licence and credits

**vimp is free, and it is not for sale.** Under the [vimp Licence 1.0](LICENSE) you may use it, change it, share it and run servers with it. When you share vimp or a changed version of it, credit Geckomacabre with a link to this repository, and don't present your version as the official one. Nobody may sell vimp or any version of it. Servers may take money, for example donations, subscriptions or perks, but never through gambling for money, loot boxes, selling in-game currency, selling Rockstar's content, brand sponsorships, ads or crypto. Your own resources and scripts are yours. This paragraph is a summary; the licence text decides.

Contributions are welcome. By sending a pull request you agree to section 9 of the licence: you keep your copyright, and Geckomacabre may use your contribution in vimp under this licence or a later one.

Versions published up to commit c4a47fe and release v2026.12.09-c were released under GPL-3.0-or-later, and copies of those versions keep that licence.

Parts made by others keep their own licences and are not covered by vimp's: VI Menu (`vimenu/vimenu.asi`, GPL-3.0) and the projects below. The default resources are original code shaped like FiveM's cfx-server-data resources (MIT), with nothing copied.

**Ideas only, no code copied:**
- **[RageCoop](https://github.com/RAGECOOP/RAGECOOP-V)** (MIT): the car detail sync design.
- **[RDR2 Co-op](https://github.com/BigCheeseThe3st/rdr2-coop)** (GPL-3.0): status-query padding. The query itself follows Quake's and FiveM's `getinfo`.
- **[VISE](https://github.com/letilav0/VISE)** (MIT): native names for the car switches, from its 1.0.2.1 native table, checked against the game's scripts and code.
- [Menyoo DX12](https://github.com/joeplenty/menyoo-dx12)
