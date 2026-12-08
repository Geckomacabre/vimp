# Race creator: offline research notes (2026-12-07)

Sources: game scripts from the game's scripts (Xbox build b99f876b),
the pack's `shvi\native-names.txt`, VI Menu's `natives*.hpp`,
`vi_vehicle.hpp`, and the vimp repo. Nothing was run in the game. Every finding comes from reading files.

## Conventions

- Wrapper: `Vm.Native(hash, rva, RETCELLS, args...)`. The third field is the number of **return** cells.
  The argument count is the number of `pN` parameters (cells). For example, `PLAYER_PED_ID() => Vm.Native(0x6471F11FF69D8A77, .., 2)`
  returns an entity of 2 cells (`the game's scripts`).
- Entity = 2 cells. Vector3 = 2 cells (`v[0]`, `v[1]`). Blip handle = 1 cell (int). Volume = 1 cell.
- Call sites look like `Native.NS.NAME(...)` or `Native._0xHASH(...)`. The tool shows int bit patterns as tiny floats:
  `4.436936E-39f` = 0x30505F and `1E-44f` = 7. Hex floats: 0x420C0000 = 35.0, 0x42F00000 = 120.0, 0x41300000 = 11.0,
  0x40800000 = 4.0, 0x41200000 = 10.0, 0x3F000000 = 0.5, 0x3F333333 = 0.7, 0x41B2D0C8 = 22.35, 0xBF800000 = -1.0.
- Every string literal in these scripts is stripped, so a script's identity has to be inferred from the natives it calls.

## 1. Race AI

### Drive tasks used by the 10 racing scripts (arg cells, then literal call sites)

| Native | hash | cells | Call sites (file:line) and literal args |
|---|---|---|---|
| TASK_VEHICLE_DRIVE_TO_DESTINATION | 0xEBCABA7C80DBE5F2 | 13 | ped(2) veh(2) coord(2) speed style int stop straight p11 p12 |
| | | | `0x61D93266EC6606D8:30448`: speed 120.0, style 0x104216, int 4, stop 10.0, straight 10.0, 0, 0. **Next line, 30452: SET_VEHICLE_IS_RACING(veh,1)** |
| | | | `0x4281E367F697460E:7527`: 35.0, 0x30505F, 7, 5.0, 5.0, 0, 0; then SET_PED_KEEP_TASK(ped,1) (7528) |
| | | | `0x0646F1BCAA83A4DC:60030`: 15.0, 0x100214, 3, 8.5, 1.5, 1, 0 |
| | | | `0x0646F1BCAA83A4DC:86851`: 10.0, 0, 0, 5.0, 3.0, 0, 0 |
| | | | `0x2DC56A5F41279DAB:93009`: 10.0, 0x4000, 0, 1.0, 1.0, 0, 0 |
| | | | `0xC56DC9BE26F556B5:41162`: 30.0, 0x1040A3, 6, 3.0, 1.0, 0, 0, **followed at once by _TASK_VEHICLE_ADD_NEXT_DESTINATION** |
| _TASK_VEHICLE_DRIVE_TO_DESTINATION_2 | 0x2C331D45C6EF8C46 | 9 | **veh(2) coord(2) speed style int stop straight** (it takes no ped) |
| | | | `0x2DC56A5F41279DAB:57960`: speed 70.0 (local_2=0x428C0000), style 0x100015 (local_1), 2, 4.0, 10.0 |
| | | | `0x2DC56A5F41279DAB:57981`: second car, speed **70.0*0.7**, same args. The two cars are unfrozen just before (FREEZE_ENTITY_POSITION(…,0) at 57917 and 57932) |
| | | | `0x0646F1BCAA83A4DC:35201/35330`, `0x3A06D540DBC8183A:24351/24548`: speed/style from params, 0/0, 1.0, 1.0 |
| _TASK_VEHICLE_DRIVE_TO_POINT_2 | 0xE17418369ADB5767 | 7 | veh(2) coord(2) speed flags int. `0x2669F71272246081:72249/72424/72565`: 11.0, 1<<30, 0 |
| TASK_VEHICLE_DRIVE_TO_COORD | 0x9A6288581D5D55D0 | 12 | ped(2) veh(2) coord(2) speed p model flags stop straight. `0x7CCF416188A4BC1F:531195`: 22.35, 0, model, 0, 1.0, -1.0. VI Menu (`vi_vehicle.hpp:1004-1005`): speed, 0, model, 0x104083, 5.0, 10.0 ("Experimental") |
| _TASK_VEHICLE_DRIVE_TO_COORD_2 | 0x04EFA25D0FEF70FE | 9 | veh(2) coord(2) 17.0 0 style 20.0 0 (`0x9D89F49F5248673C:15733`) |
| TASK_VEHICLE_GOTO_NAVMESH | 0xC3101D11E6A5114E | 9 | `0x3A06D540DBC8183A:116077`: 8.0, 0x100014, 20.0 |
| TASK_FOLLOW_WAYPOINT_RECORDING_ADVANCED | 0x3E6435ADF303EC14 | 14 | all args are locals (`0x0646F1BCAA83A4DC:59110..59410`, `0x2669F71272246081:54278`) |
| _0x24E30812CEDC0559 (unnamed; probably vehicle waypoint playback) | | 24 | `0x2669F71272246081:95577`: ped(2) veh(2) rec, 0,0,(int 14),.., 0.2, .., -1, .., 30, 0,0,0, -1.0. Used in 124 scripts |
| SET_DRIVE_TASK_DRIVING_STYLE | 0x827750982531E41C | 3 | ped(2), style. Racing-setup values: 0x12A314 (`0x0646F1BCAA83A4DC:85452, 206645`), 0xAB00 (`0x7CCF416188A4BC1F:135406`), 1 (`0x4281E367F697460E:4068`) |
| SET_DRIVE_TASK_CRUISE_SPEED | 0x82CE26F7A3647B42 | 3 | ped(2), float. 35.0 (`0x4281E367F697460E:4070`), 120.0 (`0x61D93266EC6606D8:30521`) |

Style bitfields (decoded):
- 0x100015 = bits 0, 2, 4, 20 (the drag race).
- 0x104216 = bits 1, 2, 4, 9, 14, 20 (the 120 m/s racer).
- 0x12A314 = bits 2, 4, 8, 9, 13, 15, 17, 20 (racing-setup style).
- 0x30505F, 0x1040A3: other call sites.

The meaning of each bit in VI is not verified. They look similar to V's DrivingStyle, but that is an assumption.
The 9th cell of DRIVE_TO_DESTINATION (the int after style: 0/3/4/5/6/7) is an unknown enum.

### Racing modifiers and personality

Every racing-setup call site uses the triple ABILITY / RACING_MODIFIER / AGGRESSIVENESS = 1.0:
- `0x0646F1BCAA83A4DC:85446-85452`, `101560-101562`, `102938-102940`, `206642-206645`
- `0x2669F71272246081:14789-14791`, `0x3A06D540DBC8183A:153057-153059`, `0x3FA675FA7AEC3F1E:14801-14803`
- `0x4281E367F697460E:4062-4070` and `4119-4127`, `0x7CCF416188A4BC1F:135403-135406`

Signature: `SET_DRIVER_RACING_MODIFIER(ped(2), float)`, 3 cells.

The only value other than 1.0 is 0.5, with SET_DRIVER_ABILITY(ped, var): `0x7CCF416188A4BC1F:166227/166229`, `656505/656507`.

No dynamic per-frame rubber-banding with SET_DRIVER_RACING_MODIFIER was found. The only speed handicap seen is the
fixed `speed*0.7` for the second car (`0x2DC56A5F41279DAB:57981`). In the 2669 script, `_0x20A01C981840D3DE(veh, 0.25)` (`2669:14794`) is called right after the
triple. It is unnamed; it might be a grip or slipstream setting (guess).

### SET_VEHICLE_IS_RACING

`0x8B9E8081D61EC556`, 3 cells: veh(2), bool. Call sites:
- `0x61D93266EC6606D8:30452` (1) and `:79970` (0)
- `0x2DC56A5F41279DAB:28936/28938` (1 on both cars, scheduled with `_SCHEDULE_SCRIPT_CALLBACK(1, delegate, 500, 0)` at `:57939`)
- `0x7EFB7148894C4B30:8422` (param), `0x94684C34E4AA3A38:29088` (1)

At 2 of the 4 call sites it is preceded by the unnamed `_0x1B9107B9A2DDFF65(veh, 1)` (`2DC56:28934`, `61D93:30450`); not at `7EFB:8422` or `9468:29088`. That native sits between
SET_VEHICLE_IS_RACING and SET_VEHICLE_STAYS_FROZEN in the RVA table; its name is unknown.

### Keeping AI on task

- `SET_PED_KEEP_TASK(ped(2), 1)`: for example `0x4281E367F697460E:7528`.
- `SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(ped(2), bool)`: 3 cells, wrapper `0x4281E367F697460E:27608`.
- Ped config flags around the racing setup (`0x0646F1BCAA83A4DC:206635-206641`): 37, 21, 859, plus combat attributes 61/115/99=1 and 75=0. Their meaning in VI is unknown.

### Which script is the street race

There are no strings, so this is inferred:
- **0x2DC56A5F41279DAB looks most like a street or drag race.** `func_01EB7C` (`:57668`) unfreezes two named script vehicles. It drives both with
  _TASK_VEHICLE_DRIVE_TO_DESTINATION_2 to a context-placement coordinate (`_TRY_GET_CONTEXT_PLACEMENT_BY_KEYS`) at 70 m/s and 49 m/s.
  It then calls SET_VEHICLE_IS_RACING 500 ms later (`func_010507`, `:28922`).
- **0x61D93266EC6606D8** has a single racer at 120 m/s with IS_RACING. It looks like a getaway or chase.
- **0x0646F1BCAA83A4DC, 0x3A06D540DBC8183A, 0x2669F71272246081 and 0x3FA675FA7AEC3F1E** are large mission scripts. They lean heavily on waypoint recordings:
  REQUEST_WAYPOINT_RECORDING x43 at `0646:17375-17601`, and WAYPOINT_RECORDING_GET_CLOSEST_WAYPOINT x60.
- **0x7CCF416188A4BC1F** is a huge shared or library script.

## 2. Following a user-made route

- **Waypoint recordings are prebaked.** `REQUEST_WAYPOINT_RECORDING(nameHash)` takes 1 cell (`0646:17375`). No native was found that builds one from points.
- **`_TASK_VEHICLE_ADD_NEXT_DESTINATION`** is 0x143AE814E2EDA7EB, 4 cells: veh(2) coord(2). It is the only "chain" native seen.
  - `0xC56DC9BE26F556B5:41166` calls it right after TASK_VEHICLE_DRIVE_TO_DESTINATION (`:41162`) with the next volume's coordinate. That queues one look-ahead point, so the car does not stop at the first point.
  - `0x365C8C032F81CF0E:28019/28024` calls it with a real coordinate, then with a zero vector. Whether the zero clears the queue is unknown.
  - Only 3 scripts use it, so it may hold only one queued point (unverified).
- `TASK_FOLLOW_POINT_ROUTE` (0x11DECFABEA00D8D0, 10 cells, 43 scripts) is an on-foot route in V. In VI it was not seen with vehicles, and its args are unknown.
- `_SIMULATED_ROUTE_CREATE` (0x547C02B702A44CA5, 4 cells → handle; `0xF3A7D3E23A9D193E:6609`) computes ETAs. It is not a driving task.
- **Conclusion:** re-task per checkpoint. Use DRIVE_TO_DESTINATION or _DRIVE_TO_DESTINATION_2 to point N, then ADD_NEXT_DESTINATION(N+1) so the car keeps a racing line through N. Re-issue on every pass.

## 3. Checkpoint visuals

### Blips

- `BLIP_ADD_FOR_COORDS(styleHash, coord(2))` is 0x09692FFDAAB262AC, 3 cells, returns 1 cell.
  - Literal call: `BLIP_ADD_FOR_COORDS(0x1857A152, coord)` at `0x7CCF416188A4BC1F:52868` and `:53216`.
  - 0x1857A152 = joaat("BLIP_STYLE_OBJECTIVE"), checked by brute force.
- `BLIP_ADD_MODIFIER(blip, hash)` is 0x40E921D099D2C9B5, 2 cells.
  - With the objective blip: 0xDA5E1F53 (`:52870`), and optionally 0xEDF7D6CB (`:52904`).
  - 0xB946AEF0 = BLIP_MODIFIER_HIDDEN.
  - Others seen: 0xC48CE84F, 0x7A4B329E, 0x8884F563, 0x13EB206C, 0x826769AC, 0xE9D6C2B (names unknown).
- Other blip natives:
  - `_SET_BLIP_LABEL_KEY(blip, 0x65B9D8DA)` (0xDDBB343E2839E45E, `:52890`)
  - `_BLIP_SET_STYLE(blip, 0x7343EB17|0x25C1C0DD)` (`7CCF:226802`)
  - `SET_BLIP_COORDS(blip, coord(2))`, 3 cells (`3A06:5659`)
  - `REMOVE_BLIP(blip)`, 1 cell; `DOES_BLIP_EXIST`, 1 cell
  - `BLIP_ADD_FOR_ENTITY` 0x2591839EDC08B3D0
- Sprite: `SET_BLIP_SPRITE(blip, spriteHash, 1)`, 3 cells: `7CCF:389850` (0xCFD1BBE2), `:463302` (0x4FB084ED), `:378339`.
- The system is RDR2-style (style plus modifiers). No *named* SET_BLIP_COLOUR or SET_BLIP_ROUTE; colour is probably a modifier (guess).

### GPS route

- No named native in native-names.txt starts or draws a GPS route (searched for GPS, ROUTE, MULTI_ROUTE, CUSTOM_ROUTE, BLIP_ROUTE). About two thirds of the table is unnamed, so an equivalent can't be ruled out. V hashes give 0 hits, but VI rehashed every native, so that proves nothing.
- Only GET_GPS_BLIP_ROUTE_FOUND / _LENGTH exist (0 cells in, 1 out), at `0x37D3FB226EB4305F:87349` and `0xF3A7:112696`.
- So a GPS route to a blip does exist, but the switch that turns it on was not found. It is probably a blip modifier.
- Candidates to test in game: 0xDA5E1F53 and 0xEDF7D6CB on a BLIP_STYLE_OBJECTIVE blip. **Unresolved.**

### World markers

- No *named* CREATE_CHECKPOINT or DRAW_MARKER. About two thirds of the table is unnamed, so an equivalent can't be ruled out. V and RDR2 hashes have 0 hits, which proves nothing because VI hashes differ.
- The 10 racing scripts call no named marker, ptfx or draw native. Options:
  - props (vimp `CreateObject`)
  - DRAW_LIGHT_WITH_RANGE 0xF206D80B2D261FB3
  - ptfx (REQUEST_NAMED_PTFX_ASSET)
  - a label projected with GET_HUD_SCREEN_POSITION_FROM_WORLD_POSITION 0x710EF4BD4C637E9D plus vimp's UI_DRAW_TEXT

### Countdown and position UI

- No scaleform or countdown native was found. The race scripts' UI calls are `_UILOG_PRINT_CACHED_OBJECTIVE(7500)` (`2DC56:19623`) and `_UILOG_CLEAR_CACHED_OBJECTIVE()`.
- The rest goes through script-side UI classes (`Virtual.type_*`). It is not reachable as simple natives.

## 4. Starting grid and pass detection

- **Vehicle creation:** the game creates vehicles asynchronously.
  - `_0xE964952958DEF7B3` (VI_CREATE_VEHICLE_ASYNC, 14 cells → request) at `the game's scripts`.
  - VI_CREATE_PED_INSIDE_VEHICLE_ASYNC 0xC66E5C39D8F38065 (9 cells) at `the game's scripts`.
  - The race scripts don't create vehicles; they fetch level-placed ones with VI_GET_SCRIPT_VEHICLE_BY_NAME 0xEB4FCC8E8A932C82.
  - vimp uses Larp `script_call` instead (see 5b).
- **Seating:** `SET_PED_INTO_VEHICLE(ped(2), veh(2), seat)`, 5 cells. -1 = driver (`0x0646F1BCAA83A4DC:3296`); 0 and 2 are passengers.
- **Freeze until go:** `FREEZE_ENTITY_POSITION(veh(2), bool)`, 3 cells.
  - `2DC56:57917` and `:57932` unfreeze both cars (with SET_ENTITY_COLLISION(…,1,0,0) and SET_ENTITY_INVINCIBLE(…,0)), then issue the drive tasks in the same function.
  - `SET_VEHICLE_FORWARD_SPEED(veh(2), float, ?)` has 4 cells (`4281E:27674`). It could give a rolling start.
- **Pass detection:** no script implements a player checkpoint race; this is the generic pattern the scripts use for "arrived". Squared-distance checks: `Operations.packed_vector_dot3(d,d) < 16.0` (`2DC56:12240`), `> p3*p3` (`:39695`), `<= 10000.0` (`0x365C8C032F81CF0E:27970`, 100 m).
  - Also `IS_POINT_IN_VOLUME(volume, coord(2))`, 3 cells → bool (`2DC56:5181`). Those volumes are level-authored (`_CREATE_VOLUME_BY_HASH`).
  - No dedicated "checkpoint passed" native exists. Use distance (plus a plane or dot test against the heading to the next point).

## 5. vimp fit

### (a) Calling natives

- **By name:** any undefined global resolves to `rt.native(name)` (`prelude.lua:355-362`). The table comes from native-names.txt at run time (`lib.rs:140-151`, `natives.rs:178-191`).
  - Unnamed natives are reachable as `N_0x<lowercase hex>` (`natives.rs:22-26`).
- **Citizen.InvokeNative** accepts a hash or a 'NAME' (`runtime.rs:1163-1178`).
  - Result markers: ResultAsInteger, ResultAsFloat, ResultAsVector, ResultAsEntity, ResultAsLong, ResultAsString.
  - Pointer markers: PointerValueInt, PointerValueFloat, PointerValueVector.
  - `Citizen.Entity(h)` passes an entity as 2 cells (`prelude.lua:310-329`).
- **Packing without a signature:** Lua integer → int; non-integer number → f32 bits, so always write `35.0`; vector3 → 2 cells; string → pointer (`runtime.rs:1344-1399`).
- **Limits:** 32 arg cells and 4 return cells (`ffi.rs:116,128`). The default result is the low 32 bits.
- **Signatures:** only about 46 built-ins have one (`natives.rs:110-160`). No natives.json is shipped.
- **Trap:** host functions (GetEntityCoords, DoesEntityExist, …) shadow the natives of the same name.
- **Unnamed natives:** a name string goes through the table or `sdk_hash` = `0x5649<<48 | joaat(name)` (`natives.rs:17-19`). Whether the host resolves `N_0x…`/`_0x…` names that way is **unverified**. Passing the raw hash as a Lua integer, as in `Citizen.InvokeNative(0x1B9107B9A2DDFF65, …)`, goes straight to `ffi::call` (`runtime.rs:1166-1167`; `ffi.rs:113` says "SDK name hash or id"). It is untested in game.
- **Status:** named natives work as is. Unnamed ones are unverified. A natives.json would only be a convenience (config, not Rust).

### (b) CreateVehicle and CreatePed

- **Args:** CreateVehicle and CreatePed both take `(model, x, y, z, heading, isNetwork)` (client `scripted.rs:143-165,296-299`).
  - CreatePed drops pedType only when it gets 6 or more args, so pass 7 args, FiveM-style.
- **Model:** pass the model **name** or `GetModelKey`, not `GetHashKey` (64-bit model keys, `model.rs:62-70`).
- **Async:** the handle is reserved at once but only exists after the spawn completes. Poll DoesEntityExist (`client.rs:824-849`).
- **Networking:** isNetwork **matters**; it decides whether the entity is networked.
- **Taming:** every ped vimp spawns is made invincible, ignores events and won't ragdoll (`game.rs:162-167,259-261`). That is good for racers.

### (c) Sync

- **Ownership:** the server decides it (`crates/vimp-server/src/world.rs:211-256`, every 500 ms, range 400 m).
  - A vehicle's driver owns it, if that driver is a player.
  - An entity whose owner is active stays with that owner. It is handed over only if the owner is more than 400 m away **and** another player is at least 30% nearer.
  - Entities are deleted only when the owner has left and nobody is within 400 m.
  - **Solo host:** an AI car 500 m ahead stays with the host. Solo racing is fine in pure Lua.
- **Rates:** the owner streams position, heading and velocity at 20 Hz. Every client gets a replica, moved by SET_ENTITY_COORDS_NO_OFFSET 100 ms behind.
- **Gaps:**
  1. No seat sync for non-player peds (`msg.rs:109-115`), so remote players see the car move with no driver seated.
  2. If the owner changes, the new owner's copy has no task and stops.
  3. Each player may make at most 64 entities.
- **Lua workaround:** network only the cars (isNetwork = true). Drivers are **local, non-networked** peds (isNetwork = false). The owning client keeps a real AI driver. **Whichever client gains control** of a car (`NetworkHasControlOfEntity` turns true), not only the host, spawns a driver and re-tasks it. Other clients may seat a cosmetic local ped.
- **Hard blocker to verify first:** vimp itself says "ped task natives are not mapped on this build" (`README.md:188-189`; `crates/vimp-asi/src/game.rs:7-8`). The same header (`game.rs:3-4`) says the async natives crash when a plugin calls them. vimp's only TASK_ signatures are TASK_WARP_PED_INTO_VEHICLE and TASK_STAND_STILL (`natives.rs:142-143`). Whether TASK_VEHICLE_* moves a car when called from vimp is unproven.
- **Proper fix:** seat sync and AI-pinned ownership = **Rust**.

### (d) Input

- IS_CONTROL_PRESSED has a signature. IS_CONTROL_JUST_PRESSED works by name (mask the result `& 0xFF`). Control ids are unverified for VI.
- No RegisterKeyMapping or key events. RegisterCommand works through chat.
- While the menu, chat or a focused page is open, vimp holds input. With Larp v5 that is the keyboard only; older Larps hold everything (`ui.rs:184-186`, `game.rs:505-521`).
- Gamepad reading is in Larp's API but not exposed to Lua: **Rust**.

### (e) HUD without focus

- `Citizen.InvokeNative('UI_DRAW_TEXT', text, x, y, scale, font, 0xRRGGBBAA, align)` each frame. It is a Larp SHVI overlay call, used by `resources/[gameplay]/playernames/client.lua:54`, and is not in native-names.txt.
- An NUI-lite `Render(rows)` side panel works without focus but is hidden while F7 is open; 40 rows max.
- Chat lines (8 lines, 15 s fade).
- **Status:** enough for position, lap and countdown. Pure Lua.

### (f) Files

- SaveResourceFile is server-only and writes inside the resource folder (`files.rs:72-79`). The client can only LoadResourceFile files it downloaded. There is no KVP.
- Store races on the server and push them to clients by event. Pure Lua.

### (g) Events and state

- TriggerClientEvent(name, id or -1), TriggerServerEvent, RegisterNetEvent (required), 1 MiB per message.
- State bags: GlobalState (server only), Player(id).state, Entity(h).state with AddStateBagChangeHandler.
- Timers: CreateThread, Wait, SetTimeout.
- GetGameTimer is **per process**, so send countdowns as server-relative offsets.
- Pure Lua.

## Recommended native recipe

P = proven by a script call site; G = guessed or unverified.

1. **Spawn the car:** `veh = CreateVehicle('<name>', x, y, z, h, true)`; poll DoesEntityExist. (vimp host. P that the host function exists; G that it works in game; README says untested)
2. **Spawn the driver:** `CreatePed(4, '<ped>', x, y, z, h, false)` (7 args, local ped, see 5c). `SET_PED_INTO_VEHICLE(ped, veh, -1)`, 5 cells. (P `0646:3296`, seat -1)
3. **Racer personality:**
   - `SET_DRIVER_ABILITY / SET_DRIVER_RACING_MODIFIER / SET_DRIVER_AGGRESSIVENESS (ped, 1.0)` (P, 9 call sites)
   - `SET_DRIVE_TASK_DRIVING_STYLE(ped, 0x12A314)` (P `0646:206645`)
   - `SET_PED_KEEP_TASK(ped, 1)` (P `4281E:7528`)
   - `_0x1B9107B9A2DDFF65(veh, 1)` then `SET_VEHICLE_IS_RACING(veh, 1)` (P `61D93:30450-30452`)
   - Note: BLOCKING_OF_NON_TEMPORARY_EVENTS is already applied by vimp's taming (G that this is enough).
4. **Grid:** `FREEZE_ENTITY_POSITION(veh, 1)` while the countdown runs, `(veh, 0)` at go (P `2DC56:57917`).
5. **Drive to checkpoint N:** pick one of these.
   - `_TASK_VEHICLE_DRIVE_TO_DESTINATION_2(veh, cpN, 70.0, 0x100015, 2, 4.0, 10.0)` (P `2DC56:57960`, the drag race; units assumed m/s)
   - `TASK_VEHICLE_DRIVE_TO_DESTINATION(ped, veh, cpN, 120.0, 0x104216, 4, 10.0, 10.0, 0, 0)` (P `61D93:30448`)
6. **Look-ahead:** `_TASK_VEHICLE_ADD_NEXT_DESTINATION(veh, cpN+1)` (P `C56DC:41166`; G that it smooths the line or holds more than one point).
7. **Chain N..M:** for each racer, test distance squared to cpN against r² (for example 12 m), from GET_ENTITY_COORDS (2 return cells). On a pass, N++ and re-issue steps 5 and 6. (P method: dot3 checks; G radius)
8. **Player's next checkpoint:**
   - `b = BLIP_ADD_FOR_COORDS(0x1857A152, cp)`, `BLIP_ADD_MODIFIER(b, 0xDA5E1F53)` (P `7CCF:52868-52870`)
   - On a pass, `REMOVE_BLIP(b)` or `SET_BLIP_COORDS(b, next)` (P `3A06:5659`)
   - GPS route: G, test the modifiers 0xDA5E1F53 / 0xEDF7D6CB and read GET_GPS_BLIP_ROUTE_FOUND.
9. **World marker:** G. Use a prop via CreateObject, or text drawn at GET_HUD_SCREEN_POSITION_FROM_WORLD_POSITION.
10. **HUD:** UI_DRAW_TEXT every frame for position, lap and countdown (P in vimp's playernames resource; G in race use).
11. **Sync:**
    - The server owns the race state (GlobalState.race = {cps, startAt}) and the results (events).
    - The host client owns the AI cars and re-tasks them on any ownership change.
    - (G; seat sync for remote viewers needs Rust)

## Lua form (how a call looks in vimp)

```lua
local e = Citizen.Entity
-- 13 cells: ped(2) veh(2) vec(2) speed style int stop straight p11 p12 -- floats must be written with .0
Citizen.InvokeNative('TASK_VEHICLE_DRIVE_TO_DESTINATION', e(ped), e(veh), vector3(x, y, z), 120.0, 0x104216, 4, 10.0, 10.0, 0, 0)
Citizen.InvokeNative(0x143AE814E2EDA7EB, e(veh), vector3(nx, ny, nz))       -- _TASK_VEHICLE_ADD_NEXT_DESTINATION (raw hash, G)
local blip = Citizen.InvokeNative('BLIP_ADD_FOR_COORDS', 0x1857A152, vector3(x, y, z), Citizen.ResultAsInteger())
Citizen.InvokeNative('BLIP_ADD_MODIFIER', blip, 0xDA5E1F53)
```

## Open items (in-game tests, when a test window is given)

- Does a task native called from a vimp fiber move a ped at all? VI Menu marks DRIVE_TO_COORD as "Experimental".
- What the 9th cell of DRIVE_TO_DESTINATION and the int in _2 mean (0/2/3/4/6/7).
- The GPS-route blip modifier.
- Whether ADD_NEXT_DESTINATION queues one point or many.
- What `_0x1B9107B9A2DDFF65` does.
