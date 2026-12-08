# vimp

Player-hosted multiplayer for GTA VI on the **Larp** emulator, modelled on FiveM: a server
(listen, inside a player's game, or dedicated `vimp-server.exe`), clients that download the
server's client resources, and Lua 5.4 resources with FiveM's scripting API
(`fxmanifest.lua`, `Citizen.CreateThread`, events, exports, commands, state bags, natives by name).

vimp is a Script Hook VI plugin (`vimp.asi`) for Larp's built-in Script Hook VI host. It targets
Larp only (title build b99f876b74d4a77f).

## Layout

| crate | what |
|---|---|
| `crates/vimp-proto` | the wire protocol: versioned messages, MessagePack values, player/entity state, state bags, resource lists and chunked files, join codes, model keys |
| `crates/vimp-net` | UDP transport: connections, reliable-ordered and unreliable-sequenced channels, fragmentation, acks and resends, heartbeats/timeouts, out-of-band packets; the rendezvous service (room codes, hole punching) |
| `crates/vimp-script` | the Lua runtime: one Lua state per resource, the FiveM API (`prelude.lua`), manifests, NUI-lite pages, natives by name |
| `crates/vimp-server` | the server: handshake, players, snapshots, events, state bags, server-authoritative entity ownership, deferrals, `server.cfg`, ACEs, resource manager and console; `vimp-server.exe` |
| `crates/vimp-client` | the client core, independent of the game (`Game` trait): join, download and hash check, local player streaming, remote players and entities with interpolation, overlay UI (menu, chat), client resources; `StubGame` for tests |
| `crates/vimp-launcher` | `vimp-launcher.exe`: a FiveM-style launcher, the server browser (LAN, favourites, recent, direct connect, codes) and the game started through the pack's `play.ps1` |
| `crates/vimp-asi` | `vimp.asi`: the client and listen server inside Larp, the `Game` trait on Script Hook VI natives and Larp's `script_call` |
| `resources/` | default resources (original code): spawnmanager, mapmanager, sessionmanager, chat, playernames, basic-gamemode, hardcap, rconlog, and `example` |
| `server.cfg` | the default config for those resources |

## How it works

- **Topology.** One process is the server (a hosting player's game runs it on its own thread;
  or `vimp-server.exe`). Everyone, the host included, is a client of it over UDP.
- **Join.** `Hello` (protocol version, name, password) -> scripts' `playerConnecting`
  (deferrals, `setKickReason` + `CancelEvent`) -> `Welcome` with the client resource list and
  their SHA-256 file hashes -> the client downloads what its cache lacks (16 KiB chunks,
  each file's hash checked), computes the manifest hash itself and sends it back; a mismatch
  refuses the join. Then the world: players, replicated state bags, networked entities.
- **Players.** Each client streams its ped's state (position, heading, velocity, model,
  vehicle and seat, health, flags) 20 times a second on a fixed schedule (not every frame) on
  the unsequenced channel; the server relays snapshots; clients show remote players as peds
  driven along an interpolation buffer (100 ms in the past, more for a sender whose updates
  arrive sparse or late, then extrapolation).
- **Vehicles.** A car's owner also sends its turn rate (from its rotation between sends).
  Copies are steered by physics (velocity and rotation, eased the same at any frame rate),
  extrapolated along the turn when updates are late, their wheels turned to match the turn
  rate and their engine running; passengers sit in their real seat, re-checked every second.
- **Vehicle details** (RageCoop's vehicle sync, protocols 7-9). Every update of a vehicle carries
  its switches (engine, lights, high beams, siren, horn, indicators) with a mask of those its
  owner's game could read; about twice a second (at once for a new spawn, VI Menu's shared ones
  included) the owner sends its detail: colours, mods, plate, livery, lock, broken windows, open
  and broken doors, burst tyres, body/engine/tank health, each field only when it could be read.
  The server keeps the last detail of each vehicle for players who join later. A copy is
  changed only where the detail differs from what was last applied to it (no call while nothing
  changes); a repaired car (windows or doors whole again) is fixed and given its state anew, as
  is a copy made anew. On this build the lock, windows (taken out when broken), doors, tyres,
  the three healths, the engine, siren and horn, and the car's looks (paint, neon, window tint
  and styling, as GTA VI's recipes: protocol 9, `crates/vimp-asi/src/carlook.rs`) are synced.
  Colour indices, mods, plate, livery, lights, high beams and indicators are carried by the
  protocol, but this build has no reader and writer pair known for them (see
  `crates/vimp-asi/src/game.rs`). Car looks and the horn are new and not yet tested in game.
- **Entities.** Networked vehicles/peds/objects have net ids from the server and one owner
  that simulates and streams them. The server decides ownership: a vehicle's driver owns it;
  an entity whose owner left goes to the nearest player in range (client-made ones with nobody
  near are deleted); a far owner hands it to a player much nearer. A vehicle you drive that
  the server does not know yet is registered as yours.
- **Scripts.** Server resources run on the server; client resources run in each game. Net
  events carry MessagePack argument arrays; only `RegisterNetEvent`ed names are taken from the
  network. State bags: global (server-set), player (its own client may set), entity (its owner
  may set); `replicated` keys go to everyone.
- **Time and weather** (FiveM's vSync idea, built in). One authority, chosen in server.cfg
  (`sv_worldSync`): `host` (default), one player's game is the source (the listen server's own
  player, else the lowest id; kept until it leaves) and reports its clock and weather every 2 s;
  `server`, the server runs its own clock (a game minute per `sv_clockMsPerMinute` ms) and
  weather; `off`. The others set their clock when it is more than a game minute off and stop
  it when the world's is stopped; a new weather comes over `sv_weatherTransition` seconds (at
  once the first time) and the game's own weather cycle is frozen in between. The console and
  scripts (`world_weather`, `SetWorldWeather`...) override in both modes, the source's game
  included. Leaving gives each game its own clock and weather back.
- **Appearance.** Each client reads its player's worn items (clothing, hair: the title's worn
  list, `_0x21657BA953693A3B`) every second and sends its look (model + item keys) when it
  changes; the server keeps it for late joiners. A replica with that model is dressed the way
  the title's scripts dress a ped: a new appearance request, the replica's own body captured,
  each item that has a slot and fits the body added, then finalized and applied through
  Larp's look wrappers (`script_call` 0xFFFFFF05/0xFFFFFF06, Larp 2026-12-06 or later), the
  request released. Re-dressed when the look changes or the replica is remade. Population
  clones keep the game's own look.

## Building

```
cargo build --release
```

- `target\release\vimp.dll` is the plugin: copy it as `vimp.asi` (a release build is staged
  at `dist\vimp.asi`; `dist\` is not committed).
- `target\release\vimp-server.exe` is the dedicated server.
- `target\release\vimp-launcher.exe` is the launcher (see Launcher under Playing).

Tests (all offline, no game): `cargo test --workspace`. They include a loopback test with a
real server and simulated clients over UDP (`crates/vimp-client/tests/loopback.rs`), the
default resources end to end with two and three clients (`tests/resources.rs`), Lua API tests
(`crates/vimp-script/tests/lua.rs`) and protocol fuzz/round-trip tests.

## Installing (Larp)

1. Larp with Script Hook VI on (`LARP_SHVI=1`), as for any plugin.
2. Copy `vimp.asi` into the Script Hook VI `scripts` folder.
3. For hosting, copy `server.cfg` and `resources\` into `scripts\vimp-server\` (or point
   `server_cfg=` in `vimp.ini` at them).
4. Start the game. vimp writes `vimp.ini` beside itself on first run.

## Playing

- **F7** opens the menu: Host, Join (type `ip:port`, an address code or a room code), Players,
  Disconnect. **T** opens chat; `/command` runs a command (client commands first, then the
  server's). Escape closes.
- **Host** starts the listen server on `port` (UDP, default 30120) and joins it. The menu
  shows an address code (your LAN address and port, e.g. `7ZQ3M-0FV8K`) that others can type
  instead of the address; with a rendezvous service configured, a six-letter room code.
- **Join** over the internet needs the host's UDP port forwarded, or both sides using a
  rendezvous service (`vimp-server --rendezvous 0.0.0.0:30199` on any public machine;
  `rendezvous=` in `vimp.ini` and `sv_rendezvous` in `server.cfg`), which punches through
  most home NATs.

### Launcher

`vimp-launcher.exe` goes in the pack's folder, beside `play.bat` (or set the pack folder in its
Settings). It keeps its settings, favourites and recent servers in `vimp-launcher.ini` beside
itself; passwords are not saved.

- **Servers.** LAN: found by a broadcast status query on UDP 30120-30123 (and the host port).
  Favourites, Recent, and Direct connect (`ip:port`, an IP, an address code or a room code;
  room codes need a rendezvous service in Settings). Each server shows its name, players/max,
  ping, password lock and protocol. A server on another protocol than the pack's `vimp.asi` is
  shown in red and cannot be joined.
- **Connect / Host.** The launcher checks the pack (`play.ps1`, `larp\larp.exe`,
  `shvi\scripts\vimp.asi` and its protocol, the game folder), then starts `play.ps1` with
  `-GameDir`, `-Name`, `-Console`, `-KeepRamGB` and `-RunWorld` from its settings, and
  `VIMP_JOIN`, `VIMP_HOST`, `VIMP_PASSWORD`, `VIMP_PORT` and `VIMP_RENDEZVOUS` in the environment.
  It shows how the game ended and, if it failed, the log's path.
- **Status query.** Out of band on the server's own port, Quake/FiveM style:
  `\xFF\xFF\xFF\xFF getinfo <challenge>` (the launcher pads it to 240 bytes) is answered with
  `infoResponse\n\hostname\..\clients\..\sv_maxclients\..\protocol\..\challenge\..\needpass\0|1\vimp\<build>`.
  Dedicated and listen servers answer alike; older servers leave out the last two keys.
- **Public list** (off by default). With a rendezvous service set and "show the public list"
  ticked, a Public tab lists the servers that asked to be listed (`sv_public 1` in server.cfg,
  or `public = 1` in vimp.ini / "put my server on that list" in the launcher when hosting). The
  service only hands out room codes and addresses (`rv list <page>`, padded, answered with
  `rv servers <page> <more> CODE@addr...`, 20 a page, at most 3 listed rooms per IP); the
  launcher asks each host for its status and joins by room code, so a host without a
  forwarded port can still be reached by hole punching.
- `VIMP_LAUNCHER_BIND` (e.g. `127.0.0.1:0` or one adapter's address) sets the address the
  launcher's query socket binds.

#### Pack updates

The launcher keeps the pack up to date from this repository's GitHub Releases, at start and
with **Check for updates** (Pack panel).

- **Where.** Only in a pack install: a folder with the stamp `vimp-pack.json` (the manifest of
  the installed release) whose `larp\` and `shvi\` are real folders. Anywhere else (a developer's
  folder with `larp\` as a junction to a build) it shows "updates off (not a pack install)" and
  touches nothing. The folder updated is the pack folder in Settings (empty: the launcher's own).
- **What.** Each release carries `manifest.json` (version, the protocol `vimp.asi` speaks, every
  file's path, size and sha256) and one zip per component: `launcher`, `pack-scripts`, `larp`,
  `larp-nvidia`, `larp-fsr`, `larp-d3d12`, `shvi-base`, `vimp`, `vimenu`, `source`. The launcher
  compares the files on disk with the manifest (content, not version numbers) and downloads only
  the components with a changed or missing file. Files the new release no longer has are
  removed if they are still as the last update installed them.
- **How.** Downloads go to `.vimp-update\` in the pack; each zip and each file is checked
  against its sha256 before anything in the pack changes. Then, with larp not running from that
  pack, each old file is moved aside and the new one moved in; a failure moves everything back.
  The stamp is written last. When the launcher itself was replaced (Windows lets a running exe
  be renamed) it starts the new one with `--after-update <old version>` and closes; the new one
  deletes the old exe once it is free.
- **Player files are never written:** `game-dir.txt`, `vimp-launcher.ini`, `home\`,
  `shvi\scripts\vimp.ini`, `vimenu.ini`, `VIMenu-World.ini` and `vimp-cache\`, nor anything the
  manifest does not list. A default settings file a release ships is written only when it is
  missing. `shvi\scripts\vimp-server\server.cfg` takes updates only while it is unedited.
- **Protocol.** After an update the Pack panel shows the new `vimp.asi`'s protocol. A server on
  another protocol says whether this pack or the host's is behind the newest release.
- **Token.** The repository is public (since 2026-12-08): updates need no token, and release
  launchers are built without one. A token can still be built in from `VIMP_UPDATE_TOKEN`
  (`option_env!`) or set as `update_token = ...` in `vimp-launcher.ini` (for a private fork);
  one GitHub refuses is dropped and the request made again without it. It is sent only to
  `api.github.com` (asset downloads are redirected elsewhere, without it) and is never shown or
  logged. Never commit it.
- **Publishing.** `tools\publish-pack.ps1 -Pack <pack folder> -Version <version>
  [-TokenFile <file>] [-Set 'path=file']` runs `vimp-pack` (the privacy audit: player files,
  logs, saves, the DLSS 5 / ReShade kit, IP addresses and personal paths in text files and in
  source zips), writes the component zips, `manifest.json` and `VIMP-<version>.zip` (the whole
  pack with its stamp, for new players) to `dist\release-<version>`, then creates the release
  `v<version>` on `main` with `gh`. `-NoUpload` stops before the upload.

### vimp.ini

| key | default | |
|---|---|---|
| `name` | player | your name |
| `password` | | the joined server's password |
| `port` | 30120 | the port you host on (and the default when joining without one) |
| `join` | | join this on load |
| `host` | 0 | host on load |
| `rendezvous` | | `host:port` of a rendezvous service |
| `public` | 0 | hosting: also put your server on the rendezvous service's public list |
| `menu_key`, `chat_key` | F7, T | |
| `server_cfg` | `vimp-server\server.cfg` | the listen server's config |
| `natives`, `natives_json` | the Script Hook VI folder's `native-names.txt` | native names (and optional NativeDB signatures) for scripts |
| `interp_delay_ms`, `send_rate` | 100, 20 | the interpolation delay; updates you send a second (a fixed rate, whatever your fps) |
| `adaptive_delay` | 1 | the delay grows for a player whose updates arrive sparse or late (up to 400 ms) |
| `vehicle_smoothing`, `vehicle_turn` | 1, 0.25 | cars driven by physics, not placed; how fast their rotation follows (per 60 Hz frame) |
| `vehicle_steer` | 1 | other players' cars turn their wheels to match their turn rate |
| `combat` | 1 | other players' weapon in hand, aiming and shots are sent and shown |
| `friendly_fire` | 1 | your hits on other players (and on cars/peds they own) are sent to them; theirs are applied to you |
| `max_shots_per_s` | 20 | most of your shots sent a second |
| `population` | 1 | population sync: players near each other see the same ambient peds and traffic |
| `population_priority` | 1 | who runs the shared population (highest near, then lowest id); 0 on a slow PC |
| `population_radius`, `population_peds`, `population_vehicles` | 110, 20, 12 | shared within this distance of the other players, at most this many |
| `population_cleanup` | 1 | showing another player's population removes your game's own ambient peds/cars near you |
| `cull_range` | 400 | others' entities further than this are not made in your game (0: all) |
| `appearance`, `appearance_interval_ms` | 1, 1000 | your clothes and hair are sent and others' shown on their peds; how often yours are read |
| `vehicle_details` | 1 | others' cars show their lock, damage (windows, doors, tyres) and health as their owner's game does |
| `world_sync` | 1 | your game shows the server's time and weather (and may be the source others follow); 0: your own |

Every key can be set by an environment variable `VIMP_<KEY>` (`VIMP_NAME`, `VIMP_PORT`,
`VIMP_JOIN`, `VIMP_HOST`...), over the file; `VIMP_INI` points at another ini file.

### server.cfg

FiveM's console syntax: `endpoint_add_udp`, `sv_hostname`, `sv_maxclients`, `sv_password`
(vimp's), `sv_friendlyFire 0|1`, `sv_population 0|1`, `sv_populationRange <m>` (vimp's; defaults 1, 1,
200), `sv_worldSync host|server|off`, `sv_weather <type>`, `sv_time <h>[:<m>]`, `sv_freezeTime 0|1`,
`sv_clockMsPerMinute <ms>`, `sv_weatherTransition <s>` (vimp's time and weather sync; defaults host, -,
-, 0, 2000, 15), `rcon_password`, `sv_rendezvous` (vimp's), `sv_public 0|1` (vimp's: list on the rendezvous service's public list), `set`/`sets`/`setr` (convars; `setr` ones
reach clients' `GetConvar`), `ensure`/`start`/`stop`/`restart`, `exec`, `add_ace`/`remove_ace`/
`add_principal`/`remove_principal`. Resources are found under `resources\` next to the cfg,
`[category]` folders included. The server console (and rcon) also has `status`, `say`,
`kick <id> [reason]`, `refresh`, `resources`, `world` (time and weather status),
`world_weather <type> [transition s]` (the scripts use SUNNY, OVERCAST, FOG, RAIN, DRIZZLE, SHOWER,
THUNDER, HURRICANE; or a hash), `world_time <h> [m] [s]`, `world_freeze [0|1]`, and every command scripts register.

Dedicated: `vimp-server +exec server.cfg` (or `vimp-server server.cfg`); console commands on
standard input, `quit` to stop.

## Testing in game (not done yet: needs the user)

Nothing here has been run in the game; the offline tests cover the network, server, scripts
and client core against a stub game. To try it:

1. `cargo build --release -p vimp-asi`; copy `dist\vimp.asi` into Larp's Script Hook VI
   `scripts` folder, and `server.cfg` plus `resources\` into `scripts\vimp-server\`.
2. **Two PCs (simplest):** on the host start the game, F7 > Host (UDP 30120 must be allowed
   through the host's firewall). On the other PC, F7 > Join and type the host's LAN address
   (`192.168.x.y`, the port defaults to 30120) or the address code the host's menu shows.
3. **Two Larp instances on one PC:** start the first with `VIMP_NAME=Ann` and `VIMP_HOST=1`,
   the second with `VIMP_NAME=Bob` and `VIMP_JOIN=127.0.0.1:30120` (the environment overrides
   `vimp.ini`, which both share). Only the host binds UDP 30120; clients use a free port.
4. Check, in this order: both reach "connected" in the F7 menu; chat (T) both ways; each sees
   the other as a ped that follows them; `/car` makes a car the other sees; driving it moves it
   on the other screen; `/ping`, `/score`, `/panel` (the NUI-lite page, arrows + Enter); one
   leaves and the other sees "... left".
5. Larp's log has vimp's lines (`vimp:` and `vimp server:`), including every spawn failure.

## Scripting (what FiveM resources get)

- Manifests: `fx_version`, `game 'gta6'` (or `common`; `gta5`/`rdr3` resources are refused),
  `client_script(s)`, `server_script(s)`, `shared_script(s)` (globs, `@resource/file`),
  `file(s)`, `dependency`/`dependencies`, any metadata (`GetResourceMetadata`, including
  `<key>_extra` tables as JSON), `nui_page` (vimp's NUI-lite).
- Runtime: `Citizen.CreateThread/Wait/SetTimeout/CreateThreadNow/Await`, `promise`,
  `AddEventHandler/RemoveEventHandler/RegisterNetEvent/TriggerEvent/TriggerServerEvent/
  TriggerClientEvent` (+ Latent), `CancelEvent/WasEventCanceled`, `source`, function
  references across resources and the network boundary of exports,
  `exports('name', fn)` / `exports.res:name(...)`, `RegisterCommand` (restricted commands use
  ACEs), `ExecuteCommand`, `GlobalState`, `Player(id).state`, `Entity(h).state`,
  `LocalPlayer.state`, `AddStateBagChangeHandler`, `json`, `vector2/3/4` (math, swizzles, `#`),
  `GetHashKey` (joaat), `GetModelKey` (GTA VI's 64-bit model key), resource functions
  (`GetResourceState`, `StartResource`, `StopResource`, `LoadResourceFile`, `SaveResourceFile`
  on the server, ...), `onResourceStart/Stop`, `onClientResourceStart`, `playerConnecting`
  (deferrals), `playerJoining`, `playerDropped`, `chatMessage`.
- Server functions: `GetPlayers`, `GetPlayerName`, `GetPlayerPed`, `GetPlayerEndpoint`,
  `GetPlayerIdentifiers` (`license:` (a name hash), `ip:`, `name:`), `DropPlayer`, convars,
  `CreateVehicle/CreatePed/CreateObject` (networked, server-made), `DeleteEntity`,
  `GetEntityCoords/Heading/Model/Velocity/Type`, `SetEntityCoords`, `NetworkGetEntityOwner`,
  `GetAllVehicles/Peds/Objects`, `IsPlayerAceAllowed`; time and weather (vimp's, as vSync's
  exports): `SetWorldWeather(type or hash, [transition s])`, `GetWorldWeather()` (a name),
  `SetWorldClock(h, m, s)`, `GetWorldClock()` (h, m, s), `FreezeWorldClock([bool])`,
  `IsWorldClockFrozen()`, `GetWorldSyncSource()` (a player id, or -1: the server or nobody).
- Client functions: `PlayerPedId`, `PlayerId` (vimp's player ids are server ids everywhere),
  `GetActivePlayers`, `GetPlayerServerId`, `GetPlayerPed`, net id conversions, `CreateVehicle/
  CreatePed/CreateObject` (networked when `isNetwork`; the handle is valid at once and the
  entity appears a few ticks later, GTA VI creates entities asynchronously), `DeleteEntity`,
  `GetConvar`, and **every native by name**: any global name that is not defined resolves to the
  native of that name (`GetEntityCoords` -> `GET_ENTITY_COORDS`) from `native-names.txt`,
  called through Script Hook VI. `Citizen.InvokeNative(hash or 'NAME', ...)` with
  `Citizen.ResultAs*`, `Citizen.PointerValue*` and `Citizen.Entity(h)` (an entity argument for a
  native without a known signature: GTA VI entity references are two cells).
- Sandboxing: client resources come from servers, so their Lua has no `io`, no `os` beyond the
  clock and dates, no binary chunks, a 256 MiB memory limit and a 3 s watchdog per call.

### NUI-lite (honest version of NUI)

FiveM's NUI is HTML in an embedded Chromium. Larp has no browser in the game, so vimp does not
pretend to have one: `ui_page 'html/index.html'` is reported and ignored. Instead a resource
may declare `nui_page 'page.lua'`: a Lua page that draws rows into the overlay's side panel.

- Client script side (FiveM's API): `SendNUIMessage(msg)`, `RegisterNUICallback(name, fn(data, cb))`,
  `SetNuiFocus(focus)`, `IsNuiFocused()`.
- Page side: `OnMessage(msg)` receives `SendNUIMessage`s (and `{callback=, result=}` replies),
  `OnKey(key)` gets `up/down/left/right/enter/back/escape/tab/space` or a character while
  focused, `Render(rows)` draws (`{text=, value=, tone=, selected=, head=, title=, rule=}`),
  `PostCallback(name, data)` calls a `RegisterNUICallback` handler (as an HTML page's `fetch`
  would), `SetFocus(on)`.

Full HTML NUI would need CEF (or another browser) rendering into Larp's overlay: a Larp change
well beyond a plugin table slot.

## Known gaps vs FiveM

- Population sync is OneSync's idea on what this build allows: the server makes one player of
  each group within `sv_populationRange` the population host; the host networks its game's
  ambient peds and cars near the others (found by sampling `GET_CLOSEST_PED`/`GET_CLOSEST_VEHICLE`
  around them, since Larp's Script Hook VI has no pool walk: `world_get_all` is unsupported),
  drivers with their cars, nearest first and budget-limited, streamed at a distance-scaled rate;
  followers set the density multipliers to 0 each frame and remove their own ambient entities
  near them. Players apart (or with `sv_population 0`) each keep their own.
- Combat follows FiveM's model: the shooter's game decides hits on a replica and sends the
  damage to the victim's owner, who applies it (`APPLY_DAMAGE_TO_PED`); replicas follow their
  owner's health and death. Shots are replayed on the shooter's replica as visual bullets
  (`SHOOT_SINGLE_BULLET_BETWEEN_COORDS`, no damage). The weapon in a replica's hand is set
  with `SET_CURRENT_PED_WEAPON`; this build's name table has no `GIVE_WEAPON_TO_PED`, so a
  replica that does not own the weapon may show empty hands while its shots still show.
  Clients raise `gameEventTriggered('CEventNetworkEntityDamage', {...})` when hurt.
- No routing buckets, no `PerformHttpRequest`, no JS/C# runtimes, no streaming of custom
  assets (`stream/` folders), no txAdmin, no server-side ped/vehicle natives beyond the
  functions listed above (the server has no game).
- Identifiers are not accounts: `license:` is a hash of the player's name. Use passwords and
  ACEs on `ip:` principals for trust.
- While a game is paused (pause menu, loading), its client does not tick: more than 10 s and
  the server times it out. The listen server itself keeps running on its own thread.
- One local game hosting is also a player: if the host leaves, the session ends (no host
  migration).

## Licence

GPL-3.0-or-later. The default resources are original code following the shape of FiveM's
cfx-server-data resources (MIT) without copying them.

Credits for ideas (no code copied): vehicle detail sync follows RageCoop's design (switches with
every update, a full state twice a second, applied only on change; github.com/RAGECOOP/RAGECOOP-V,
MIT, Copyright (c) 2022 github.com/RAGECOOP); the launcher pads its status query so an answer is never
larger than the question, as RDR2 Co-op's LAN query does (github.com/BigCheeseThe3st/rdr2-coop,
GPL-3.0); the status query follows Quake's and FiveM's `getinfo`. Native names for the
switches read and set by hash (engine running, siren, horn) come from VISE's 1.0.2.1 native table
(github.com/letilav0/VISE, MIT), checked against the title's scripts.
