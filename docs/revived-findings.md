# What vimp took from ReVIved-MP

[ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP) (DerpyLeader, GPL-3.0) is another GTA VI
free-roam mod on larp. Its author offered to collaborate. vimp uses its **findings** only (which
game tables, commands, argument layouts, limits and orders of operations), written again in vimp's
own code. No ReVIved code is copied.

A second source: some addresses and command layouts ReVIved uses come from the
[viper](https://github.com/viper-community/viper) layout tables (GPL-3.0) it builds on: the outfit
commands' hashes, the outfit lookup and lock, the asset streamer's arguments. vimp uses those
facts too (item 2), checked against the game's code bytes; no viper code is copied either.

Addresses are RVAs of build b99f876b from the image's preferred base 0x140000000. Every call into
the title's own code checks the code bytes there first and does nothing on a mismatch.

## 1. The new-vehicle table that froze the game (their A106)

**Their finding** ([a106-pending-set-overflow.md](https://github.com/DerpyLeader/ReVIved-MP/blob/main/docs/findings/a106-pending-set-overflow.md)):
the world entity manager (pointer at 0x99AAD30) lists every vehicle made from parameters in a
100-entry table (+0x3290: capacity, count, ids) until the title's post-create step takes it off.
The insert has no bounds check and the next field is a lock word: the 101st entry deadlocks the
game. Their cars were made by a direct engine call that skips the post-create step, so the table
filled on busy roads.

**vimp:** vimp's cars come from the title's async create command (through larp's vehicle wrapper),
not from a direct engine call. The only caller of the title's create-from-parameters found is its
vehicle spawner, which runs the post-create step for each request it made, so vimp's cars should leave the
table by themselves. Rather than trust that, `crates/vimp-asi/src/pending.rs`:
- reads the table; no new vehicle is asked for while 60 or more are listed (a log line says so);
- checks each car vimp made 3 s after it appeared, and before vimp deletes one: if it is still
  listed it is taken off with the title's own remove (0x3F30D40, the call its post-create step
  ends with), and a log line says so;
- logs a new high of the table at 10 or more entries.

**Their second limit** (README "Achievements log", 0.0.70 to 0.0.71): asking for a script reference
for every nearby object filled a fixed pool and the title stopped itself. vimp's `share_props`
lists every object through larp's `world_get_all`, which makes a reference per object. larp
already bounds this (it stops making object references at half the pool, and some larp builds
cannot list at all), so vimp cannot run it dry; but the references stay until the objects go.
vimp now reads the pool (pointer at 0x98F84A0, capacity +0x0C, in use +0x10) and skips object
listings while more than a quarter of it is in use, leaving the game's own scripts more room (one
log line). Population scans list peds and vehicles only, as before.

**Tests:** `pending::tests` (the table read from bytes, bounded at its capacity, an overrun
reported full, another layout refused; the pool header read).

**In game:** a session on a busy road with `shared_population = 1`: `vimp.log` should have no
"still in the game's table" lines (if it has some, the title does not finish vimp's cars and the
remove is what keeps the game alive) and no "next car waits". With `share_props = 1`, note whether
the "script references are N% used" line appears.

## 2. Carried bags (their 0.0.73 stash bag)

**Their finding** (README "Achievements log" 0.0.73 and "Grey areas"; code in
[dedicated.rs](https://github.com/DerpyLeader/ReVIved-MP/blob/main/client/src/game/dedicated.rs),
the remote players' outfit references): a carried bag is the strap item plus an outfit **asset**
that the player's outfit refers to (a 12-byte reference, the stash bag's ending in `..0401`).
Applied the plain way, the asset replaced everything the body wore (a floating bag); the
apply-outfit command's last argument set to true keeps the clothes. A bag dropped on the ground is
not shared by them either (their A122 is open): no finding to use for that half.

**vimp** (`crates/vimp-asi/src/bag.rs`, `bag_sync = 1`, on with `appearance`):
- every 3 s the local player's outfit is captured into an appearance request and its asset
  references are read from the request's entry under the title's outfit lock; the bag is the last
  one that is not a body (a body's ends in kind 4: a player on an NPC model has one, a story
  player on foot none). As with the worn-list read, a marker file is kept while the first read
  runs; found at the next start, bags are not read that session;
- it rides in the look's item list as three tagged keys, so no protocol change: an older vimp finds
  no slot for them and leaves them off;
- on a copy, once its clothes are on and checked, the asset is streamed with the title's streamer,
  waited for, then put on with the apply-outfit command and the keep-clothes flag; again after each
  new dressing (a dressing replaces the bag); taken off with the next look that has no bag.

**Tests:** `bag::tests` (a reference through the look and back in any order, partial tags ignored;
references parsed and capped, bodies not taken for bags; a bag waits while the copy is being dressed and goes with the copy).

**In game:** carry the stash bag. Your `vimp.log`: "bags: you carry …". The other player's log:
"bags: a player's bag put on their copy (ok, …)", and on their screen the bag on your back with the
clothes still on. Drop it: the copy loses it with the next look. If a copy shows bare with only the
bag, set `bag_sync = 0` and report it (the keep-clothes flag did not hold).

## 3. Car looks as fitted items (their A114, 0.0.63)

**Their finding** (README "Achievements log" and "Grey areas", "Car looks" row; code in
[dedicated.rs](https://github.com/DerpyLeader/ReVIved-MP/blob/main/client/src/game/dedicated.rs),
the vehicle look reader and applier; background in
[a86-vehicle-paint.md](https://github.com/DerpyLeader/ReVIved-MP/blob/main/docs/findings/a86-vehicle-paint.md)):
GTA VI has no paint value. A car's look is its list of fitted items, 130-160 per car, paint among
them, kept on the car's appearance component (the title's lookup by object id at 0x4E68150; count
at +0x304, item pointers at +0x308, each item's hash at +0x20). Copying the whole list with the
add (0xF8D9720AB9633C40) and remove (0xBAF45734DD937C4E) natives made 52 of 52 copies identical.
The natives only queue the change; the car's component applies it a moment later.

**vimp** (`crates/vimp-asi/src/carlook.rs`):
- owners read their car's whole list (every 3 s per car) and send it as a new `VehicleDetail`
  field (`fitted`, up to 200 hashes of 4 bytes, so a detail still fits one packet; protocol
  11 -> **12**) when it changed, and every 5 s anyway; when the list cannot be read, the old
  per-category recipes go instead;
- a replica gets the difference 1.5 s after the list arrives (a car just made settles first):
  what it lacks added, what the owner's car lacks taken off, at most 40 calls a tick; read back
  2 s later and worked on again, 4 passes at most (their order); a car not readable for a moment
  is tried again; one log line per car says how it ended.

**Tests:** `carlook::tests` (the list read from memory and its diff; a replica fitted in passes; a
list that never takes stops after one pass), `vehicle::tests::fitted_items_go_as_one_list_when_they_change`, the proto round trip, caps,
refusals and the one-packet size, the fuzz generator, and the loopback test
`fitted_item_lists_reach_every_copy` (five cars of 160 items, through the server, to a second
player and a late joiner).

**In game:** both players on protocol 12. Get in a car with an unusual paint: the other player's
`vimp.log` has "car look: a replica has its owner's N fitted items" and the colour matches on their
screen. "items off after N passes" means some items did not take on that copy.

## 4. Jump, climb, crouch, standing on things (their A102)

**Their finding** ([a102 task](https://github.com/DerpyLeader/ReVIved-MP/blob/main/tasks/a102-jump-climb-vault-crouch-a-80f5.md),
results in [a93-viewer-tests.md](https://github.com/DerpyLeader/ReVIved-MP/blob/main/docs/findings/a93-viewer-tests.md),
"jump/climb/height"): they have no better jump command than vimp. They use the same TASK_JUMP and
TASK_CLIMB, and how the jump looks on the copy was never checked. What made "standing on a car"
match was a **height rule**: a copy more than 0.45 m above or below its player, within 3 m, for
0.4 s while the player is not jumping, climbing or falling, is put at the player's spot; a second
fix within 2 s pins it there while the player stands. A body on a car roof then matched its
player's height. They also read **climbing or vaulting** as one flag and replay it with TASK_CLIMB,
and hold a crouched, still body with a **timed duck** (2.6 s), given again every 2 s.

**vimp:**
- `motion::HeightRule` in `drive_on_foot` (remote players and ped clones), not while the copy is
  down or mid-jump, and only while its player stands (a copy trailing on stairs or a slope is
  lower by itself);
- new state flag `CLIMBING` (IS_PED_CLIMBING or IS_PED_VAULTING on the sender); copies get
  TASK_CLIMB on its rising edge and are not re-tasked for 1.5 s;
- `ped_crouch` gives TASK_DUCK 2600 ms, and a crouched copy standing still gets it again every
  2 s (a walk task had replaced the open-ended duck);
- vimp already held off re-tasking for 0.8 s after a jump (what their copies also needed).

**Tests:** `motion::tests::a_copy_off_its_players_height_is_put_there_then_pinned`,
(including a runner on a slope left alone), `gait_hold_tests::climbs_heights_and_ducks` (one climb per edge, the copy put on the roof after
0.4 s, ducks at 0, 2 and 4 s).

**In game:** stand on a car roof: the other player's copy of you is up there within half a second.
Climb a wall or vault a fence: the copy climbs. With `stance_sync = 1`, crouch and stand still: the
copy stays crouched. Jumps: still the open question vimp's log already tracks ("rose N m").

## 5. Further items

### 5a. Ped commands that crash on far, simplified peds (their "guards for three game natives")

**Their finding** (README "Achievements log" 2026-12-07 night; code in
[dedicated.rs](https://github.com/DerpyLeader/ReVIved-MP/blob/main/client/src/game/dedicated.rs),
the ped component checks): far pedestrians are kept in a simplified form that lacks some
components, and a few commands look a component up and use it unchecked: IS_PED_IN_WRITHE,
GET_ITEM_INTERACTION_STATE, the task-giving helper, CLEAR_PED_TASKS_IMMEDIATELY and
HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY (the last two named with their lookups).

**vimp** calls two of them: HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY on every replica that lost health
(adopted game peds included), and CLEAR_PED_TASKS_IMMEDIATELY when a copy leaves a car.
`crates/vimp-asi/src/pedguard.rs` looks the component up first with the title's own lookup
(0x4F03110 and 0x4E59150, by the ped object's id at +0x9C, which the title's own callers pass) and
skips the command for a ped without it; for the damage query both the victim and the attacker, as
they check both. vimp does not call the other three.

**Tests:** `pedguard::tests` (ped ids by their type bits). The lookups themselves need the game.

**In game:** nothing to see when it works; a crash in those commands should no longer happen.

### 5b. Looked at, nothing taken (yet)

- **Held items** (rod, binoculars, flashlight): their A98 found that the equipped slot holds two
  hashes, the weapon info's (what GET_CURRENT_PED_WEAPON-style reads give) and the inventory
  item's (what a ped can be given), and fixed guns with the item hash; vimp's guns already show.
  Their binoculars pair maps to a hash vimp's table names as the Military Pistol, and their README
  lists "item in hand" as open. No usable finding.
- **Damage between players and on NPCs, damage from cars:** done in round two, see R1 below.
- **Vehicle condition** (A114): the same natives vimp already uses (doors, windows, tyres, health
  on the 0-1 scale). Nothing new.
- **NPC outfits as one asset** (A115, done in round two, R3), **police across players** (A116, done
  in round two, R2), **robbery pieces** (A123):
  real findings (dress a copy from the original's outfit asset reference; wanted player hosts its
  area, officers' shots by ammo; two state bits per breakable object at +0xB0 and +0xEE), each a
  feature of its own. `bag.rs` already has the reference reading and streaming the first needs;
  their A126 warns that capturing a ped without its clothing component crashes the game, so that
  needs a component check first.
- **The crash while bodies are rebuilt** (their A107, 0x50B42E7): they saw it when writing asset
  references into an outfit whose assets were not streamed. vimp does not write references; `bag.rs`
  streams before applying.

# Round two

## R1. Damage between players and on NPCs, damage from cars (their A79, A119, B123)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A79: the shooter's
game decides. A copy losing health within 1.5 s of the local player's own shot (seen as the held
weapon's ammo going down) is a hit; hits are summed over 200 ms, and the copy's health is put back,
so it dies when its player does and not before. A119: a copy stands a little off from the original,
so replaying the shooter's bullet at the owner's misses; the follower reports the damage instead,
and the host fires a bullet carrying it into the original from one metre on the shooter's side,
owned by the shooter's body, so the ped reacts as to a shot; 300 ms later a ped whose health did
not drop by half of it is set by hand. B123: hits and deaths get separate rate budgets on the
server, so a burst of hits never drops a death.

**What vimp had.** Shooter-decides already (FiveM's model), but a drop counted only when the game's
damage record (HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY) named our ped or car. Our guess for the 🐞
"damage from cars doesn't show on the others' copies" (seen 2026-12-08) is that the record does
not name the driver, or the car, when a car hits someone; that was not checked in the game, so the
first car hits are logged (below) to confirm it. The owner applied reported damage with APPLY_DAMAGE_TO_PED only.

**What we did.**
- `vimp-client/src/combat.rs`: a `Blame` record of what the local player did lately: when it last
  fired (the SHOOTING flag, which the game side already raises on an ammo drop) and, while it
  drives (driver's seat only, so passengers don't report the same ram), where its car went at
  2 m/s or more over the last second. A copy's health drop is ours when the damage record says so,
  when we fired in the last 1.5 s, or when our car passed within 6 m of it in the last second (our
  own rule for rams and run-overs; they have no car finding). Damage is summed per copy over
  200 ms and sent once; a sum mostly from a ram goes with weapon 0. The first 8 ram reports are
  logged ("vimp: ram: ..." with the damage and whether the damage record named us too), so one
  test session shows whether the record was the gap. The copy's health is put back
  either way while it and its owner live.
- `vimp-asi/src/hitcheck.rs` and `apply_damage` in `game.rs`: a reported weapon hit on a ped we own
  (not the local player) becomes a bullet with that damage, from one metre on the attacker copy's
  side, chest high, owned by the attacker's copy (the 12-cell SHOOT_SINGLE_BULLET_BETWEEN_COORDS
  the scripts call with damage 100). Car damage and hits on the local player still use
  APPLY_DAMAGE_TO_PED. Every hit is checked 300 ms later: health not down by half of it is set to
  health less the damage, or 0 (with the attacker as killer). A second hit on a ped still waiting
  adds to the first. Logged at the 1st, 2nd, 4th, 8th ... hit that had to be set.
- `vimp-server`: a per-player budget for damage reports, 48 a second (refilled continuously).
  Deaths are not on it: in vimp they travel in each player's own state, not as reports.

**Tests.** `combat::tests` (summing, putting back, the shot window, rams, a parked car and an old
pass not counting), `hitcheck::tests` (bullet start, verdicts, merging and timing),
`world::tests::hit_budget_refills_and_caps`, and the loopback test
`damage_from_a_car_reaches_its_victim` (a drop with nobody near is put back and not sent; Bob's car
passing at 15 m/s sends 120 with weapon 0, applied once at Ann's).

**In game.** Two PCs: run a friend over and ram their car, and check their health drops on their own
screen. Shoot an NPC the other player's game owns (shared population on): it should bleed and
react there, and the log should show few "did not take" lines. Check copies no longer die early on
your screen while their player lives.

## R2. Police across players (their A116)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A116 and their test
notes from 2026-12-08:
- police are the peds in relationship group 0xA49E591C (the series' "COP"); none near a player
  until about a minute after it is wanted;
- the game's "is shooting" flag is up for a frame and their per-tick query never saw it, so an
  armed NPC's shots are counted by its rounds going down;
- the host of an area can send its police after a wanted follower's body with the game's combat
  task, a few officers every 2 s, each officer once per player in 20 s (asked again sooner, the
  task starts over and goes nowhere);
- a player who only stands near a wanted host gets stars of its own from the armed police copies
  around it; keeping that player's maximum wanted level at 0 while the host is wanted stops it;
- officers sitting in cars, and some on foot, lack parts of a full ped, so what is asked of them
  has to check for the part first (their task part check).

**What vimp had.** Each player's wanted level travels already (`CoopMsg::Wanted`, compass stars,
`shared_wanted` lets a friend's escape clear yours). Shared population (`population.rs`) makes one
game the host of an area and streams its peds to the followers, but nothing about their guns.

**What we did** (`vimp-client/src/police.rs`, on with shared population, `police_sync = 1`):
- **Armed peds.** The population host looks at the peds it owns four times a second (`Game::
  ped_combat`: the weapon in hand, the combat target, police or not, the rounds left). An armed
  one is reported as a new message, `EntityCombat` (protocol 13 on its own commit, 14 with R3): weapon, the player it fights,
  police and fighting flags, a wrapping shot count from its rounds going down (a drop over 8 is a
  reload or refill). Sent on change (at most every 120 ms) and every 3 s; "no weapon" when it puts
  the gun away, dies or goes. The server relays it only from the entity's owner, at most 40 a
  second a player.
- **Their copies.** A follower puts the weapon in the copy's hand and fires each new shot (at most
  4 a report, none from the first report) from the copy at the player it fights, spread around the
  chest. A bullet at the follower itself carries 8 damage; at someone else none (their own game
  plays its copy's shots at them).
- **Dispatch.** The host sends its officers within 80 m of a wanted follower's copy after that
  copy (TASK_COMBAT_PED), at most 4 every 2 s, each officer once per player in 20 s, skipping one
  already after it.
- **Watchers.** A follower whose host is wanted, and who was not wanted itself then, has its
  maximum wanted level set to 0 (read first, 5 if unreadable) and put back when the host's level
  goes to 0. A follower already wanted is in the chase and left alone, so `shared_wanted` works as
  before.
- **Guards** (`pedguard.rs`): the target and group queries only on peds with their task part
  (lookup RVA 0x4DA10F0); the combat task only when the two parts the task-giving code reads
  unchecked are there too (0x4E371C0, 0x4EF6280). The lookups' first bytes are checked against
  this build before use.

**Tests.** `police::tests` (shots by ammo, reload and refill ignored, report timing, only new
shots played, wrapping counts, dispatch limits and the 20 s rule, the watcher cap), the loopback
test `police_chase_a_wanted_follower_in_both_games` (Bob gets no stars while Ann is wanted and his
maximum comes back; Ann's officer goes after Bob's copy once; three rounds gone at Ann's are three
bullets with damage at Bob in his game), and the protocol round-trip fuzz with the new message.

**In game.** Two PCs with `shared_population = 1`. Host gets 2+ stars with the follower nearby: the
follower should get no stars and see officers aim and fire at the host's copy (muzzle flash,
sound). Follower gets stars: officers on the host's screen should go after the follower's copy,
and their shots should hurt the follower on their own screen. Watch for a crash when officers in
cars are near (the guards should skip them). Not seen on their side either: whether the combat
task makes officers actually attack a copy.

## R3. NPC outfits as one asset (their A115), with the capture guard first (their A126)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP):
- A115: copying an NPC item by item goes wrong (the game's add-item command refuses items with an
  owner-specific variant; written in directly, half still don't show). A ped's outfit instead
  refers to the outfit asset the game dressed it from (its body and base clothes), a 12-byte
  reference, the first in the list. Streaming that reference and applying it to the copy, as the
  game dresses a new ped, made 22 of 23 copies exact against 4 of 52 from items. A ped the game has
  just made may still be dressing, so they read each ped again every 6 s and send a changed one.
- A126 (two crash reports from 2026-12-08): the outfit capture command reads the ped's clothing
  part without checking it (count at +0x154 of the part from lookup 0x50A16E0); a ped without it
  takes the game down. A ped no longer in the pool crashed the capture's handle resolve.

**What vimp had.** `bag.rs` (round one) reads a ped's references with the capture and streams and
applies one with the keep-clothes flag, for the local player's carried bag. NPC copies wore the
game's own random variation of their model.

**What we did.**
- **The guard first** (`pedguard::CLOTHING`, lookup RVA 0x50A16E0, first bytes checked against this
  build): `bag::read_refs` captures nothing for a ped without its clothing part, the local player's
  included. Checked here: the capture at 0x1AD8E80 reads `[part + 0x154]` right after the lookup.
  For NPCs the ped must also still exist and be alive (DOES_ENTITY_EXIST, IS_ENTITY_DEAD) before
  the capture; the first 50 NPC reads of a session keep a marker file, as the bag read does, and a
  marker found at the next start turns NPC outfit reads off for that session.
- **The host's side** (`population::OutfitReads`, `Client::outfits`): every ped this client owns
  (shared NPCs, script peds) is read, never-read ones first, 2 a pass every 250 ms, each again every
  6 s (unreadable: in 2 s); the first reference (`bag::worn_from`) goes out in a new message,
  `EntityOutfit` (protocol 14), when new or changed. The server takes it only from the ped's owner,
  relays it, and keeps it for players who see the ped later.
- **The copies.** The outfit is streamed and applied with the keep-clothes flag off (it replaces
  what the copy wears; `bag::Bags::outfits`), once per copy, again when the copy is remade.
- `npc_outfits = 1` in vimp.ini (with `appearance`).

**Tests.** `population::tests::outfits_are_read_new_first_and_sent_on_change`, `bag::tests`
(the NPC's reference is the first), the loopback test `npc_copies_wear_their_originals_outfit` (Bob's
copy dressed once from Ann's ped's outfit; Cara, joining later, gets it from the server), and the
protocol fuzz with the new message. The guard and the capture on NPCs need the game.

**In game.** Two PCs with `shared_population = 1`: NPC copies on the follower's screen should wear
the same clothes, hair and body as on the host's. Watch the host's log for "reading an NPC's
outfit stopped the game" after a crash, and for "the game did not take" lines on the follower.

## R4. Tooling: capture key (F9) and Send-Logs

**What they had.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP): in a hand-played
two-game run the tester presses F4 when something looks wrong, and both players' state and what the
six nearest NPCs (and their copies on the other game) do are recorded, with a screenshot of both
screens; `Send-Logs.cmd` in their kit zips what the game logged, and their crash reports of
2026-12-08 were written from such ZIPs. The idea only; nothing of theirs was used. Ours records one
game's view per press (each player presses F9 in their own game; both files go in the reports) and
takes no screenshot.

**What we did.**
- **Capture key, F9** (`vimp-client/src/capture.rs`, `Client::capture`; `capture_key = F9` in vimp.ini,
  empty turns it off). One text file, `vimp-capture-YYYYMMDD-HHMMSS.txt` (UTC), in the pack's
  `home\logs` (else `vimp-captures` beside vimp.ini): protocol, our id, phase and population role,
  everyone's wanted level; each player as their game last sent them (position, heading, velocity,
  speed, health, flags by name, model, weapon, vehicle and seat, time) and, for the others, their
  copy here (made or not, position, health, how far it is off); the 12 nearest networked entities
  (net id, kind, model, owner, ours or not, made or not, position and health here, what the owner
  last sent and how far off it is). A chat line names the file (no folder); one a second at most;
  the key is not passed on while chat or a menu has the keyboard. No addresses or paths go in it.
- **Send-Logs** (`tools/send-logs.ps1`): finds the pack at or above itself (or `-Pack`), takes
  `home\logs\*.log` and the captures from the last 2 days (`-Days`), `shvi\scripts\vimp.ini`,
  `vimp-server\server.cfg` and its logs, notes any crash markers (`vimp-*-check.tmp`) left behind,
  and writes `vimp-logs-<time>.zip` to the Desktop with `ABOUT.txt` listing what is in it. Every
  file is rewritten with IPv4/IPv6 addresses, address and room codes, password/token/licence-key
  settings, the pack folder, user folders and the user and computer names replaced. Crash dumps are
  left out (memory cannot be cleaned). It sends nothing: the player looks inside and passes it on.

**Tests.** `capture::tests` (file names by date, leap day included; the text), the loopback test
`the_capture_key_saves_both_players_and_the_nearest_npcs` (F9 at Ann's with Bob and a shared NPC: one file,
both players, Bob's copy, the NPC as ours; a second press within a second makes none),
`ini::tests` (the key: F9 by default, empty off). `send-logs.ps1 -SelfTest` checks the redaction
on 20 lines (addresses, clock times kept, codes, secrets, paths, hex and version numbers kept); it
was also run on a made-up pack folder and on three real play logs copied out of a test install:
the only dotted quads left were 127.0.0.1, and no user or computer name was left. Paths outside the
pack (a developer's own folders) are kept, as are paths inside `<pack>`.

**Why F9, not F4.** Their key is F4, but the pack's Script Hook VI .NET opens its console on F4;
VI Menu has F5, vimp's menu F7 and the emulator F8 and F10. `capture_key` changes it.

**In game.** Press F9 while connected: the chat line names the file and it is in `home\logs`.
Check F9 does nothing else in the game or in VI Menu. Run Send-Logs from the pack folder and look
inside the ZIP.

## R5. Looked at, not built: name tags in the game's UI, robbery object state

- **Name tags** (their M1 "ghosts"): ReVIved projects each body's head through the live camera and
  draws the tag in its own DXGI overlay. vimp draws only through Larp's two panels (`menu_show`,
  `hud_show`: fixed places, no text at a screen point), and this build's script commands have no
  text drawing at all (no DRAW_TEXT family; GET_SCREEN_COORD_FROM_WORLD_COORD exists). The game's own
  world prompts (`_UI_PROMPT_CONTEXT_SET_POINT` / `_RADIUS` / `_VOLUME`, `_SET_INTERACTION_ACTION_TEXT`)
  might carry a name at a point, but nothing creates such a prompt from a script that we know of, and
  guessing their arguments offline risks a crash. What is there instead: the co-op compass (name,
  distance, direction, stars) and `friend_blips`. Next step, in game: probe the prompt commands on
  the local player, or ask Larp for a "text at screen point" call and project with the command above.
- **Robbery object state** (their A123, 0.0.69): the game keeps "has been broken" (bit 1 of the
  dword at +0xB0 of the object) and "fully looted" (bit 0 of the byte at +0xEE); they report changes
  near the player by model and the place the object first stood (within 0.12 m), and apply them with
  `_DAMAGE_OBJECT_FRAGMENT_BY_INDEX` on every fragment (BREAK_ENTITY_GLASS and bullets did not set
  "broken"; panes need it after the fragment damage) and `_SET_ENTITY_FULLY_LOOTED`; the server keeps
  the states for late joiners. Not built: it needs a walk of the object pool that makes no script
  handles. Their first version asked for a handle per nearby object a few times a second and the
  title's handle pool ran out (two crashes on 2026-12-08, c93-99/100); vimp's only object listing,
  Larp's `world_get_all`, makes a handle per object, which is the same trap (vimp's round-one guard
  only stops it before the pool runs low). With a pool walker in vimp-asi (the object pool's layout
  for this build) the rest is a message like `EntityOutfit` and a server store.

# Round three: everything else

Every finding and task number in [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP) (its
`tasks/`, `docs/findings/`, README and code at 0.0.75), and its features with no number, against
vimp. **Taken**: built here (section named); **equal**: vimp already does it as well or better
(why); **n/a**: their own process, builds or tooling with nothing to take; **not possible**: why;
**open**: theirs is open too, or not done this round (why). Their numbers are reused for two
things a few times (A2, A106, A107, A119, A123, B102, B117); both are listed.

Sweep (2026-12-09): every task number in their `tasks/` (98) and every A or B number in their
README, AGENTS.md, CLAUDE.md, `docs/` and `tasks/` is in the table below with a verdict; none is
left to check.

| ID | Theirs | Here |
|---|---|---|
| A2 | Respawn position continuity; runner vehicle evidence checks | respawn taken (T10); the evidence checks are their runner's, n/a |
| A46, A64 | Runner version tag; the first plan | n/a |
| A65 | Larp on the tester's PC, a probe DLL | n/a (their setup) |
| A66 | Local player state and camera | equal: vimp reads the local player (position, heading, velocity, seat, model, weapon, aim) and the gameplay camera through named natives every frame; their memory offsets are not needed |
| A67 | Overlay: name tags, blips, player list, chat | name tags not possible yet (R5); blips equal (`friend_blips`); the player list equal (the co-op compass and the menu); chat equal (vimp's chat with join, leave and death lines, T3) |
| A68 | Bodies on foot; the ped pool | equal: vimp makes a real ped for each player through the game's own commands (Larp's script calls), so no borrowed pool ped and no position put back every frame |
| A69, A71, A73, A75, A82, A83, A90 | Runner jobs, overflow lists, test plans, perf and hit runs | n/a (their process) |
| A70 | Vehicles: spawn or borrow, seat the body | equal: vimp makes, or takes the same-model car on the spot (twins, T2), and seats the copy; seats and boarding are synced (round one, A125 test) |
| A72 | A PS5 mod menu cross-reference (natives, clone ped, places) | equal: vimp names natives from Script Hook VI's list (`native-names.txt`); their PS5 menu table confirms the hashes are shared across platforms, which vimp already relies on |
| A74 | Dedicated remote player bodies | equal: a dedicated ped per remote player, dressed as theirs (Look), removed when they leave, is vimp's design from the start |
| A76 | Script Hook VI SDK: named natives, ABI | equal: vimp is a Script Hook VI plugin and calls natives by their SDK names |
| A77 | Player model sync | equal: model and outfit are synced (Look on change, relayed at most every 250 ms, kept by the server for joiners) |
| A78 | Held weapon, shots seen and heard | equal: the held weapon is given and drawn on the copy (the real item, A97), and shots are replayed from the copy's muzzle with sound and tracer |
| A79 | Shooter-decides damage | taken (R1) |
| A80 | Ambient world sync (traffic, NPCs) | equal: vimp's shared population (`shared_population = 1`): the host's peds and traffic near players, the followers' own cleared, area hosts (T9) |
| A81 | A car's velocity from the real client | equal: vimp sends a car's physics velocity (and spin, steering and pedals) from the real client |
| A84 | Clean leave when the game closes | taken (T11, unconfirmed: their game did not exit on a window close, so `DllMain` may not run on every exit path) |
| A85 | UI pass: tags, session bar, map blips | blips and the player list equal (`friend_blips`, the compass); a session bar equal (the compass and the menu's player count); tags not possible yet (R5); their icon pack is theirs, n/a |
| A86, B102 | Car colours; car paint is fitted items | taken (round one, 3) |
| A87 | World tick on every frame | depends on Larp, to verify in game: vimp's script runs on Script Hook VI's script fiber and waits 0 (as often as the host runs scripts), never on a worker thread; an earlier Larp ran plugins about 5 times a second (the `vehicle_motion` note in vimp-asi), and the tick times in the net report show the real rate |
| A89 | Death announcer (kill feed) | taken (T3) |
| A91 | Find an aim task for bodies | taken with A105 (T8): no aim-at-coord task in this build; the go-to-while-aiming task stands in |
| A92 | Grey areas: native handlers read in the exe | equal: the native handlers that matter to vimp are noted at each call (argument layouts from the title's own call sites); their density finding agrees with vimp's per-frame density calls plus cleanup |
| A93 | Two games on one PC; viewer tests | two games taken (T6); their scripted viewer jobs (a runner moving the camera and taking screenshots) are their test rig, n/a |
| A94, A95 | A world car the other game lacks (a car made inside another) | taken (T2); vimp already used a same-model car on the spot (twins, 5 m) |
| A96 | A standing player's changes reach the others late | equal: vimp reads the local player every frame whatever the camera does and sends its state on a fixed schedule (20 a second), standing or not; their cause (no state while the idle camera runs) is not in vimp |
| A97 | Two-game list of small faults | equal: a copy whose player got out is taken out and stays out (seated only while the state says a car); off while aiming standing is T1; held items are given as the item's own hash, never a stand-in pistol (binoculars not checked in game); a car copy on the local player is A94/A95 (T2) |
| A98 | Gun type (two hashes per held item) | equal (round one, 5b) |
| A99 | On-foot desync: wandering bodies | taken, the two rules vimp lacked (T1); the rest equal: vimp already places a copy more than `ped_snap` (3 m) off, or stuck for 2 s, or at another height |
| A100 | Time of day from the server's clock | equal: the clock and weather come from one authority (`sv_worldSync host|server|off`), and each game is set to it |
| A101 | Parked cars the same for everyone | equal, one rule taken (T2): the host's nearest cars, parked or not, are shared, a follower uses its own same-model car on the spot and clears its own others in the area; now never a car the local player used. vimp's default is 12 cars against their 42 (`max_vehicles`) |
| A102 | Jump, climb, crouch, standing on things | taken (round one, 4) |
| A103 | Velocity-driven following of walking bodies | n/a: their own measurement found no gain (0.51 m off without it, 1.07 m with it) and left it opt-in; vimp walks copies by tasks with the T1 rules |
| A104 | The engine's own network layer is stubbed in this build | equal: vimp never used the engine's network layer; the finding (its natives are stubs in this build) confirms the choice |
| A105 | Aim and shots from the camera; an aim pose | camera aim and shots equal (vimp sends the point 60 m along the gameplay camera and fires from the body to it); the aim pose taken behind a switch (T8) |
| A106 | Pending-set overflow (busy-road freeze) | taken (round one, 1) |
| A106 | A traffic copy keeps its old model when a key is reused | equal: vimp's server gives every entity its own net id, and a game reference names one entity for its life, so a new car never takes an old copy's key (B121) |
| A106 | A stalled-thread sampler | not taken: a debugging tool for the busy-road freeze, which is fixed (round one, 1); it reads return addresses on other threads' stacks, a tool of its own; the capture key and Send-Logs cover players' reports |
| A107 | Crash at 0x50B42E7 while bodies are rebuilt | equal (round one, 5b) |
| A107, B112 | A bot that aims and shoots | taken (T5, `vimp-ghost --shoot`) |
| A108 | Bodies don't play the firing animation | open on both: shots are bullets between two points (sound, tracer, impact) and the copy shows no muzzle flash; their force-fire task and shoot-at-coordinate command did not fire either |
| A108, B111 | Ambient ped outfits | taken (R3) |
| A109, A119, A127, A128 | README, public copy, branding | n/a |
| A110, B120 | An NPC's death on every screen | kills equal: a follower's hit on an NPC copy reaches the host as damage (R1) and the death comes back to everyone in the NPC's state (DEAD); knock-downs taken one way (T17: down in the owner's game is down everywhere); a knock-down made on a follower's screen still needs a message of its own |
| A111 | Players thrown about near others' cars | jack guard taken (T12, unconfirmed); the rest equal: cars vimp makes get the title's post-create (round one, 1), a car at rest where its owner's stands is left alone (no forced velocity), and traffic copies are the host's own cars |
| A112 | NPC reader (tasks, scenario, item, pace, group, downed); activity on the wire | the crash guards taken (T13: all three); pace equal (an NPC copy follows its original's position and velocity); down taken (T17, unconfirmed); scenario, item in hand and talking not done this round (T13) |
| A113 | Weather sync | equal: weather comes with the clock from the world-sync authority, with its transition |
| A114 | Vehicle condition | equal: a car's details carry doors open and broken, windows, burst tyres, body, engine and petrol health, lock, siren, lights, colours, mods, plate, livery, looks and fitted items; health is copied as the game gives it (their 0-1 scale bug cannot happen) |
| A115 | NPC outfit as one asset | taken (R3) |
| A116, B122 | Police across players, wanted host | taken (R2) |
| A117 | The same NPCs on every screen | equal: the host's nearest peds and cars are shared and the followers' own cleared in the area; vimp's caps are 12 and 12 by default (up to 32 each in vimp.ini) against their 40 walkers |
| A118 | Area hosting, seamless hand-over, "whose area" | area hosting equal; "whose area" taken (T9); the seamless hand-over open (T9: why, and the way to it) |
| A119, B123 | A joiner's hits reach the host; rate budgets | taken (R1) |
| A120 | Launcher | equal or better: vimp's launcher has a server browser (LAN, internet list, favourites, history), direct connect, hosting with a listing, saves, updates and streamer mode; their Larp page (find and check larp) is vimp's pack check |
| A121 | Split screen, no-mods launch, previous sessions | split screen taken (T6); no-mods launch n/a (a pack without vimp is plain larp); previous sessions: see the launcher row below |
| A122 | Stash bags dropped and picked up | open on both: they found nothing to sync yet; vimp's carried bags (round one, 2) cover the bag on a player |
| A123 | Hand-played recorder with an F4 marker | taken (R4) |
| A123, B124 | Smash-and-grab object state | not built (R5): it needs an object pool walker that makes no script handles |
| A125 | A car per player when several ride one car | equal, tested: a passenger never networks the car it sits in (only a driver does), and a third game shows one car with both riders, also after driving (loopback `two_riders_in_one_car_are_one_car_for_a_third`). Theirs is open and unreproduced; in game, check with three players |
| A126 | Two crashes after an area hand-over | taken (R3) |
| B90-B96, B100, B104, B110, B115, B119 | Their crates, builds, CI, reviews, releases | n/a |
| B97 | Snapshot batches dropped when reordered | equal: vimp keeps the newest sample per player and per entity (a late older one is dropped for that one only, `interp::Buffer`), not per packet |
| B98 | Server relays weapons, shots, hits | equal: shots are capped by the sender (`max_shots_per_s`) and relayed to the others; the server sends a hit to the victim's owner only, with a budget (R1) |
| B99, B117 | Ambient sync on the server; parked cars' own cap and TTL | equal: population is shared through the server with area hosts (A80, T9); parked cars are among the host's nearest cars, under one cap (12 by default), sent while near |
| B101 | Driving: the real client's car velocity | equal: see A81 |
| B102 | Server remembers outfits for late joiners | equal: the server keeps each player's look and loadout and sends them to a joiner right after it is ready |
| B103, B105, B108 | Shots and hits end to end; no stale burst on join | equal: vimp sends a shot a frame while SHOOTING is up (capped), hits as Damage reports; nothing is queued before joining. A bot drives both now (T5, `--shoot --hit`) |
| B106 | Bot soak test | taken (T5, the ignored loopback soak) |
| B107 | Session recording and bot replay | taken (T5, `sv_record`, `vimp-ghost --replay`) |
| B109 | Bot vanishes without a goodbye | taken (T5, `--vanish-at`) |
| B113 | Fake traffic along roads | taken (T5, `--traffic`, along recorded driving) |
| B114 | Bot logs peers' weapon and flags | equal: the capture key (R4) writes every player's weapon and flags by name, in a game or (through the same client code) a bot |
| B116, B117 | Climbing/crouching flag bits; an aim direction (yaw, pitch) | equal: vimp's state has CLIMBING, CROUCHING and an aim point (a world position, so yaw and pitch both) |
| B118 | Reordered host reports, a model change on a key | equal: an older entity update is dropped per entity (B97); a model change is a new entity with a new id (A106) |
| B121 | Server keyed by (kind, key) | equal: the server allocates net ids itself; a game's reference is 16 bytes and names one entity for its life, so (kind, key) collisions cannot happen |
| A-2 | Ambient road toggle; compact chat; wanted-level natives | compact chat equal (vimp's chat, with joins, leaves and deaths, T3); wanted-level natives equal (R2: read, raised and cleared, the maximum given back on leaving); the road population toggle (DISABLE_AMBIENT_ROAD_POPULATION) not taken: their measurement was inconclusive (moving traffic 0-7 while off), and vimp's per-frame density calls plus cleanup do the job; it is the next thing to try if a follower still sees its own traffic |
| (none) | People held at gunpoint | open: they read the intimidated (366) and cower (130) tasks from the ped's task list in memory, which vimp does not read (T13); copies would then get the intimidated task towards the nearest player |
| (none) | Shot down stays down, killed stays dead | killed stays dead equal (a copy dies when its original does and is left where it fell); a wounded or knocked-over ped staying down taken (T17, unconfirmed) |
| (none) | Clothing changes on players; a gun put away | equal: a look change is sent on change (relayed at most every 250 ms) and put on the copy; a gun put away is put away (SET_CURRENT_PED_WEAPON to unarmed) |
| (none) | Pedestrians flee a joiner's gunshots | taken (T15, unconfirmed); their second rule (people in front of a gun pointed their way) not taken |
| (none) | Teleport menu with named places | waiting for the ground taken (T16); teleport to a player equal (`/tp`, `/summon` with consent, the menu's "Teleport to the nearest friend"); named places not taken (their list is a file each tester supplies, none ships) |
| (none) | Crash or rejoin under the same name; bad connections | rejoin taken (T4); bad connections equal (vimp-net: heartbeats, a 10 s timeout, interpolation that holds a frozen player still) |
| (none) | Death slow motion stays local | equal: vimp syncs no time scale, so a player's death slow motion is their game's alone |
| (none) | Server pacing: join backlog, NPC combat and wanted limits | wanted (with all co-op messages) taken (T14); NPC combat equal (40 a second a player, owner only); join backlog equal by design (T14: why) |
| (none) | Tester kit; Send-Logs; Join-Larp remembers answers; ten sessions of logs | Send-Logs taken (R4); ten sessions of logs taken (T7); remembering answers equal (vimp-launcher.ini keeps the name, folders, port, host settings, favourite and 12 recent servers, the last list); the tester kit equal (vimp's packs: launcher, play.bat, README, the updater) |
| (none) | Launcher Legal, Saves and Sessions pages | Legal taken (T7); Saves equal (vimp's launcher has a Saves page); Sessions page open: the client logs it would read are larp's play logs, and a page of per-session stats is a feature of its own |
| (none) | Motorbikes, boats, planes; passengers | equal, untested in game on both sides: vimp's car sync is the same for every vehicle (position, rotation, velocity, spin, pedals and steering), and passengers are seated (A125 test) |
| (none) | A joiner sees its own store staff beside the host's ("two clerks") | open on both: staff are made by the game's scripts (mission peds), which a follower's cleanup leaves alone, as it must (they may be a mission's); sharing them needs a rule for which script peds are scenery |
| (none) | What a pedestrian holds (phone, cup) | open on both: the task that starts it is not identified (their A112) |
| (none) | Cover, dents, broken-off doors | dents and cover open on both (this build has no deformation command; cover is a stance not read yet); doors open and broken equal (car details, A114) |
| (none) | Their ideas list: shared waypoint, races and modes, spectating, voice chat, server scripting, a server browser, replay, a desync view | races and modes equal (vimp's resources: `races`, gamemodes, server-side scripts); server browser equal (A120); replay taken (T5); a desync view equal (the capture key writes each player as sent and as shown, R4); shared waypoint, spectating and voice chat are ideas in ReVIved too, not built there or here |
| (none) | `docs/game-facts.md`, `perf/`, `tests/`, `crash-reports/`, CRASH-REPORT.md | facts: their memory layouts (vimp uses named natives; what vimp reads is checked at each use, as `pedguard`); perf and two-PC test write-ups: their runs, whose findings carry the numbers above; crash reports: their players' crashes, the fixes are A126 and A107 (R3, round one); the crash-report guide equal (Send-Logs, R4) |

## T1. A standing copy that can't get back is placed; aim turns it only near its spot (their A99)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A99: a standing
player's body was seen wandering 3.6-14 m off. Bodies close to their goal got no task, the game's
own ped behaviour moved them, and forcing the aim heading on a body that was walking back made it
walk away. They place a body more than 8 m off, 3 m off in height, or 1.5 m (standing) / 3.5 m
(moving) off for 1.2 s / 2.5 s, hold a standing body still, and force the aim heading only within
1 m. After that, 7 of 7 samples were 0.1 m off.

**What vimp had.** Most of it: a copy is placed when more than `ped_snap` (3 m) off, when stuck more
than 3 m off for 2 s, when its player is at another height (round one, 4), and a standing copy
more than 0.6 m off walks back. Copies have the game's own reactions blocked. Two gaps: a
standing copy 0.6-3 m off that can't walk back (a car, a wall in the way) stayed off for good, and
an aiming copy was turned to its aim every frame wherever it stood.

**What we did** (`motion::StandRule`, `drive_on_foot`): a copy whose player stands still (not
jumping, climbing or down) and that is more than 1.5 m off for 1.2 s is placed. An aiming copy is
turned to its aim only within 1 m of its player's spot; further, its walk task is left alone.

**Tests.** `motion::tests::a_standing_copy_off_its_spot_is_placed_after_a_while`; the loopback
motion tests still pass.

**In game.** Stand still next to a car or a wall with the other player's copy pushed off (drive
into it gently): it should be back on the spot within about a second. Aim while walking: the copy
should not walk off the wrong way.

## T2. A parked car of another model makes room for a copy (their A95, A101)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A95 and A101: parked
cars are made by each game on its own, so when a player gets into one, the other game often has a
different car on that spot, and the copy was made inside it (1 m up; a bumper came off the car
beside it). They remove a driverless car of another model within about 3 m before making the copy,
and when clearing a follower's own parked cars they never remove one its player has used.

**What vimp had.** A car of the same model within 5 m of the spot already stands for the other
player's car (no copy made). A car of another model on the spot was left there and the copy was made
inside it. Population cleanup spared only the car the local player sat in at that moment.

**What we did.** `vehicle::pick_blockers`: when no same-model car is found, the cars of this game
within 3 m of where the copy is to be made, with nobody at the wheel, are removed first (logged),
except vimp's own copies and shared cars and the last 8 cars the local player sat in
(`used_vehicles`). Population cleanup now spares those 8 cars too.

**Tests.** `vehicle::tests::a_parked_car_of_another_model_on_the_spot_is_cleared` and the loopback
test `a_parked_car_of_another_model_makes_room_for_a_copy` (Bob's parked car on Ann's spot goes,
the car Bob drove 1.5 m away stays, one copy made).

**In game.** Get into a parked car the other player's game doesn't have there: their screen should
show one car on the ground, and their log "a parked car stood where vehicle ... is made: removed
first". A car you left near that spot must still be there.

## T3. Death announcer (their A89)

**What they had.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A89: a line for every
player's death, naming the killer (`REVIVED_DEATH_ALERTS=0` turns it off). vimp had none (the
bundled resources have no death messages either).

**What we did** (server, `death_line`, `sv_deathMessages`, on by default): the server notes the last
player whose damage report hurt each player. When a player's state turns dead, everyone gets a chat
line: "Bob killed Ann" when Bob hurt her in the last 10 s, else "Ann died". It needs no protocol
change and works with every client.

**Tests.** Loopback: `damage_from_a_car_reaches_its_victim` now ends with a second ram that kills
Ann and both players reading "Bob killed Ann"; `a_death_with_nobody_to_blame_is_just_a_death`
("Ann died"; nothing with `sv_deathMessages 0`).

**In game.** Kill the other player: both chats show "<you> killed <them>". Fall to your death: "<you> died".

## T4. A crashed player who rejoins takes their old place at once (their crash/rejoin)

**What they had.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP) README, "Crash / rejoin
under the same name": a restarted client takes its old place at once (runner and bot soak tests).

**What vimp had.** A game that crashed stayed in the session until the 10 s timeout, so a quick
restart showed two bodies of that player to everyone meanwhile.

**What we did** (server `on_hello`, `vimp-net` `Host::quiet_for`): when a player joins under the
name of one already in, from the same IP address, and that one has sent nothing for 1.5 s
(heartbeats come every 250 ms), the old one is dropped ("rejoined") before the new one is let in.
A different address or a live connection is never dropped, so nobody can push a player out by
taking their name.

**Tests.** Loopback `a_crashed_player_rejoining_takes_its_old_place` (Ann's client vanishes with no
goodbye, joins again 1.8 s later; Bob sees one Ann within 5 s; before this, two for up to 10 s).

**In game.** Close the game with Task Manager while connected, start it and join again: the
others should see one of you.

## T5. Test bots: shoot, vanish, replay a recording, fake traffic, soak (their B106-B113)

**What they had.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP)'s bot (Agent B's tasks
B106, B107, B109, B112, B113): a server recording of every player's position, heading and vehicle,
replayed by a bot; bots that stop sending without a goodbye and come back; bots that aim and shoot
at a named player; fake traffic along recorded roads (not through buildings); a soak test of many
bots against the server.

**What vimp had.** `vimp-ghost`: a player with no game that follows another a few seconds behind
(on foot and driving, with their looks and loadout), or drives a circle.

**What we did.**
- **Recording** (server, `sv_record <file>`; format in `vimp_proto::recording`): ten times a second
  every active player's full state (position, heading, velocity, vehicle and seat, model, flags,
  weapon, aim) and the model of the car it sits in, one tab-separated line each.
- **`vimp-ghost`** (logic in `vimp_client::bot`):
  - `--shoot NAME [--shoot-every 1.5] [--hit N]`: aims at NAME chest high, with a pistol, and fires
    a 250 ms burst every 1.5 s; with `--hit`, each burst takes N off NAME's copy here, which the
    client reports as its hit (shooter decides). Alone it stands 6 m from them; it also works with
    `--follow`, `--circle` and `--replay`.
  - `--vanish-at S [--vanish-for S]`: stops dead (no goodbye, no heartbeats), then joins again
    under its name (with T4 it takes its old place).
  - `--replay FILE [--track NAME]`: plays NAME's part of a recording in a loop, on foot and in a
    car of the recorded model.
  - `--traffic N` (with `--replay`): N cars of the recorded car's model drive the recorded player's
    driving, spread evenly along it, networked as the bot's entities.
- **Soak** (`soak_eight_players_coming_and_going`, ignored in the normal run): eight players
  walking, driving and shooting for `VIMP_SOAK_S` seconds, one vanishing and rejoining every 3 s;
  at the end all eight are in and everyone sees the seven others once.

**Tests.** `recording::tests` (a row out and back; comments, junk and NaN skipped), `bot::tests`
(a track of one player looped and blended, not blended into a car, driving rows only; bursts),
the soak run here at 15 s (5 rejoins, all in). A run against a real `vimp-server` here: a circling
bot, a bot shooting it that vanished for 3 s and was let back in at once ("rejoined"), the 445-line
recording, then a bot replaying it with 2 traffic cars and a third following that one.

**In game.** Host with `sv_record rec.txt` in server.cfg and drive around; then
`vimp-ghost --replay rec.txt --traffic 4` beside your game: your recorded self and four cars on
your roads should show. `vimp-ghost --shoot <you> --hit 10` near you: you should see the shots
and lose health.

## T6. Two games on one PC, one controller each (their A93, A121)

**What they had.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A93 and A121: two game
instances side by side for two-player tests on one PC, and launcher 2.1's split screen with mouse
and keyboard or a controller per game. Their findings: larp polls XInput slots 0-3 in every game
with no switch to limit it, and imports `XInputGetState` / `XInputSetState` by name from the
xinput DLL; keyboard input follows the focused window, pads don't; the second game needs its own
data folder (saves, settings) and can share the cache; they start larp directly because the play
script clears `LARP_*`. Both games ran at 10-18 fps together, and larp lost the GPU device twice.

**What vimp had.** `VIMP_<KEY>` overrides so two games can differ without two vimp.ini files, and
`vimp-ghost` as a second player without a game; the packs' `play.ps1` refuses to start a second
larp.

**What we did.**
- **`pad` in vimp.ini** (`vimp-asi/src/pads.rs`): empty or `all` changes nothing; `none` hides
  every pad from this game; `1`-`4` shows it only that controller, as the first. At start vimp
  finds the game's import slots for the two XInput calls in larp.exe's import table and points
  them at filters (logged: "controllers: ..."; if the imports aren't found, every pad still
  works).
- **`tools/two-games.ps1`**: from a pack (or `-Pack`), sets up larp as the pack's `play.ps1` does,
  gives game 2 its own `home\data-p2` (copied from `home\data` once), writes a host session for
  game 1 (mouse and keyboard, runs the shared world) and, once game 1's log shows it hosting, a
  join session to 127.0.0.1 for game 2 (`-Pad2`, controller 1 by default). Windows at
  `-Resolution` (1600x900); logs `play-<time>-1.log` and `-2.log`. `-WhatIf` shows what it would do.
- **Launcher**: a "Two games" button on the Play page runs the pack's `tools\two-games.ps1` with
  the launcher's game folder and name (the second game is "<name>-2").
- The packs are put together outside this repository: `tools\two-games.ps1` (and
  `tools\send-logs.ps1`) have to be copied into them.

**Tests.** `pads::tests` (the setting, the routes; the import walk finds `GetTickCount`'s slot
in the test program itself and nothing for a missing function or DLL),
`launch::tests::two_games_get_the_pack_the_game_and_two_names`; the script run with `-WhatIf` on a
made-up pack.

**In game.** Needs a strong PC. Launcher > Two games: game 1 starts; game 2 starts when game 1 is
hosting and joins it. Game 1's log says "controllers: none", game 2's "controllers: only
controller 1". A controller moves only game 2's player; mouse and keyboard play the window in
front. Watch for larp losing the GPU device (its log names the fix).

## T7. Launcher: a Legal page, the last ten sessions' logs (their launcher 2.1, 0.0.74 kit)

**What they had.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP): launcher 2.1 has a Legal
page (their LEGAL.md: unofficial, no game files, private sessions, the licence), and the 0.0.74 kit
keeps the logs of the last ten sessions. Their Join-Larp also remembers what was typed.

**What we did.**
- **Legal page** (Settings > Legal notices; text in `vimp_launcher::legal`, written for vimp): an
  unofficial fan project, no game files, private sessions only, GPL-3.0-or-later and no warranty,
  other projects' work (larp, Script Hook VI, VI Menu, ReVIved-MP's findings) and what data goes where.
- **Ten sessions of logs** (`launch::prune_logs`, before each start from the launcher): in the
  pack's `home\logs` only the newest 10 `play-*.log` (with a `.err` beside one) and the newest 10
  `ghost-*.log` are kept. Captures, traces and any other file there are never touched.
- Remembering answers: the launcher already keeps them in `vimp-launcher.ini` (no change).

**Tests.** `launch::tests::only_the_newest_ten_game_logs_of_each_kind_are_kept` (in a temp folder:
13 play logs by age, an `.err`, ghost logs, a capture and a note; the 3 oldest play logs go, the
rest stays), `legal::tests`.

**In game.** Settings > Legal notices opens the page. After eleven starts from the launcher,
`home\logs` holds ten play logs.

## T8. The aiming stance on copies (their A91, A105), off by default

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A91 and A105 (and
their grey-areas notes): this build has no aim-at-coordinate or shoot-at-coordinate task. The
go-to-while-aiming task exists (0xC7A4753FEECEA54C, 13 cells: ped, where to walk, where to aim,
move ratio, stop radius, an int, flags, a hash read only with flag 0x40, an entity the goal is
relative to); with the last four zero it walks and aims without firing. For a standing player its
goal must not be where the body stands (the task then ends at once): a goal 4 m ahead with move
ratio 0 held a pistol up, in an aiming stance, 0.0 m from the player. They give it again only when
the aim moves.

**What vimp had.** Shots and aim from the camera already (the aim point 60 m along the gameplay
camera, shots from the body to it). A copy aiming was only turned to face its aim: no stance.

**What we did** (`LarpGame::ped_aim`, `aim_pose = 1` in vimp.ini, off by default): an aiming copy
(with T1, only near its player's spot) is given that task with the goal 4 m along the aim, move
ratio 0 and stop radius 0.5, again when the aim moves more than 0.75 m or after 2 s; when aiming
ends, CLEAR_PED_TASKS. The argument layout was checked against the title's own call
(`the game's scripts`: 1.0, 0.5, 34, 132, a firing-pattern hash, an entity), and
the copy's task part is checked first (`pedguard::TASKS`).

**Tests.** None offline (a game call); the workspace tests pass with it in.

**In game.** With `aim_pose = 1` on the PC watching: the other player aims standing still; their
copy should raise its gun towards where they aim, and lower it when they stop. The log says "a
player's copy takes the aiming stance (aim_pose)" once.


## T9. Whose shared world you are in (their A118)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A118 (0.0.65): more
than one world host, one per area; their top bar says "Your area" or "*name*'s area"; and when an
area changes hands, the far pedestrians (which the game keeps in a simplified form that can't be
driven) are paired with the new host's own and swapped on the spot once the copy is dressed, so 54
of 60 stay (cars only 0-2 of them).

**What vimp had.** Area hosting already: the server groups players who share population (priority
order, each joins the nearest host within `radius`, 85 m, kept up to 1.25 x that so roles don't
flap) and tells each its role; a host nobody follows runs its own world unshared. Nothing said whose
world a player saw.

**What we did.** The co-op compass (the panel with the other players' names and distances) now
starts with "shared world: *name*'s" for a follower and "shared world: yours" for a host with
followers; nothing when nobody shares.

**Not done: the seamless hand-over.** In vimp the population a game shares stays with it and goes
with it: when roles change, the old host's shared peds and cars are deleted on every follower, and
the new host's game fills the street again (the pop-in they fixed). The way to it here: when a
follower becomes the host, release the copies it has (no longer mission entities, untamed) instead
of deleting them, so its game takes them as its own ambient peds and the next pass shares them; the
old host, now a follower, clears its own in the area as it does already. Whether a released copy of
this build carries on as an ambient ped (and drops the copy's invincibility and calm) has to be seen
in game first, so it is left for a game session.

**Tests.** `a_shared_ambient_car_can_stand_for_anothers` (loopback) now also waits for the two
compass rows.

**In game.** Two players near each other: the follower's compass starts with "shared world:
*host*'s", the host's with "shared world: yours"; walk apart past about 100 m and the rows go.

## T10. A respawn or a teleport is a step, not a slide (their A2)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A2 (Agent A-2): a
watcher's copy of a player who died and came back 1 km away slid through the world, shown 500 m
off at the halfway point; they stopped blending across the dead-to-living boundary.

**What vimp had.** The same blend: a copy is shown between the two samples around its time, so
between a death and a far respawn (or any teleport) it is placed, for a frame or two, somewhere in
between (usually under the ground), and then again.

**What we did** (`interp.rs`): two samples more than 150 m apart (`JUMP_M`: a plane at full speed
covers about 60 m between the sparsest samples) are shown as a step at the newer one, for players
and for cars; between a dead and a living sample the step starts at 10 m, so a revive on the spot
still blends.

**Tests.** `a_respawn_or_teleport_is_a_step_not_a_slide` (vimp-client).

**In game.** Have the other player die and respawn at a hospital, or use `tp`: their copy should
vanish from the old place and appear at the new one, with nothing in between.

## T11. A clean leave when the game closes (their A84)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A84 (from their B92):
when the game exits, their DLL says goodbye from its unload (`DLL_PROCESS_DETACH`), so the others
see the player leave at once instead of after the server's timeout. It only runs when the game ends
normally; a killed process runs nothing (their runner's forced stop could not show it).

**What vimp had.** A goodbye only when leaving from the menu or `/disconnect`; closing the game
left the player standing in everyone's world for vimp-net's 10 s timeout.

**What we did.** vimp-net gives a `Parting` (a copy of the socket, the server's address and the
disconnect packet); the plugin renews it every 3 s and whenever it joins, and its `DllMain` sends
it (twice, non-blocking, nothing else under the loader lock) when the game's process ends.

**Tests.** `a_parting_says_goodbye_after_the_host_is_gone` (vimp-net): the client host is never run
again, only the parting is sent, and the server sees "game closed".

**Unconfirmed.** Their A84 run found the game did not exit when its window was asked to close, so their goodbye never ran there. Exit paths to try: the game's own quit from its menu, Alt+F4, the window's X.

**In game.** Two players; one quits the game from its own menu (or the window's X): on the other
screen their copy goes at once, with "left" in chat, not 10 s later. Killing the game in Task
Manager still takes the 10 s.

## T12. Getting into a seat another player sits in (their A111 jack guard)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A111: players were
thrown about near others' cars. Among the causes, getting into a seat where another player's copy
sat: the game pulled the copy out, their code seated it again, and the two fought. Their guard,
while the local player gets in (GET_VEHICLE_PED_IS_ENTERING, GET_SEAT_PED_IS_TRYING_TO_ENTER), finds
a copy in that seat, stops the getting-in and sends the player to the first free seat.

**What vimp had.** The same tug of war: a copy pulled out of its seat is seated again within a
second ("thrown out, jacked, the car remade").

**What we did** (`Client::jack_guard`, four times a second): if the local player is getting into a
seat where a remote player's copy sits, the getting-in is stopped (CLEAR_PED_TASKS on the local
player) and the player is put straight into a free passenger seat of the same car (`free_seat`, seat
0 up, never the driver's; SET_PED_INTO_VEHICLE), or just stopped if there is none. Once a
getting-in: it is not done again until the player is seated or stops getting in. Seats with nobody
or an NPC in them are left alone (carjacking NPCs still works). `jack_guard = 0` in vimp.ini turns
it off.

**First version, failed in game (host log, 2026-12-09).** It sent the player to the free seat with
TASK_ENTER_VEHICLE(seat 0) instead. The game kept answering the driver's seat (the copy's) four
times a second, "sent to seat 0" was logged 23 times in a row, and the driver was pulled out in the
end. The seat numbers were not the cause: the game's scripts number the get-in task's seats as the
seat queries do (-1 the driver, 0 up the passengers; one sends three peds into one car with -1, 0
and 1). Why the game still answered the copy's seat after the redirect (the player's own enter
input, a stale answer, or the task itself going for the driver) is not known; seating needs no
get-in task at all. The log line now names the seat the game answered, to tell next time.

**Why enter goes for the copy's seat at all.** Since 9827727 (2026-12-08) copies are in the civilian
relationship group when friendly fire is on; before, a protagonist model came up as the player's
ally, and enter near an ally's car may have chosen a passenger seat by itself. Not checked.

**Tests.** `getting_into_a_players_seat_takes_a_free_one` (loopback): Bob's game keeps saying he goes
for the driver's seat of his copy of Ann's car whatever is done; he is put in seat 0 once, with no
get-in task, Ann's copy stays at the wheel, and the guard line is logged once. Going for a free seat
is left alone; a full car only stops him, said once.

**In game.** Ann drives; Bob walks to her car and presses enter at the driver's door: he should be
put in a passenger seat, Ann's copy staying at the wheel. The log says "the seat you went for has
another player in it".

## T13. Ped commands that crash on far pedestrians: all three guarded (their A112)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A112 (their NPC
reader, `docs/findings/a112-npc-reader.md`): the game keeps far pedestrians in a simplified form
without some of their parts, and three of its commands use a part without checking it is there:
GET_ITEM_INTERACTION_STATE (the task part), TASK_KNOCKED_OUT (the task part) and setting a ped's
health (CPed::SetHealth asks for a health part when there is none and uses the answer unchecked: a
kill applied to a ped 54 m away took their host down). They check the part before each.

**What vimp had.** The part checks of rounds one and two (`pedguard`: damage record, clearing
tasks, the task part, task giving, clothing), but none before setting health or knocking out.
vimp never calls GET_ITEM_INTERACTION_STATE.

**What we did** (`vimp-asi/src/pedguard.rs`, `game.rs`): a `HEALTH` part, the title's own lookup at
RVA 0x5049640 (read in the exe: it takes the type from the id's bits 17-21, as the others test them;
CPed::SetHealth at 0x191D9B0 and its fallback at 0x1A61C00 both call it, and the fallback uses a
null answer). `set_health` and `apply_damage` leave a ped without it alone (logged at the 1st, 2nd,
4th ... time), and `ped_down` (TASK_KNOCKED_OUT) needs the task part. The lookup's first 16 bytes
are checked first, as for the others, so another build falls back to calling as before. This lookup
is the least proven of the parts (a generic one by type, not a ped-only one): `health_guard = 0` in
vimp.ini turns it off, and it is unconfirmed until seen in game.

**Not done (open).** Their reader goes further: the ped's task list read from memory (the summary at
+0x350 of the task part), its scenario type, pace, the item in its hand, talking, being down, all
sent in spare fields and mimicked on copies (walk at the original's pace, the scenario taken in
place, down when it is down). In vimp an NPC copy is placed where its original is every frame, so
the pace already matches; the rest is open: the task-list offsets are not checked for vimp here,
their scenario mimic started 3 scenarios in 110 s, and a knock-down made on a follower's screen
needs a message of its own (theirs is `AmbientKill` with a "how"). The scenario and pace reads
exist as named natives in this build (IS_PED_ACTIVE_IN_SCENARIO, GET_PED_DESIRED_MOVE_BLEND_RATIO,
GET_IS_TASK_ACTIVE), so this is work not done this round, not a wall. "Down" is done (T17).

**Tests.** None offline (a game memory call); the workspace tests pass with it in.

**In game.** Shared population on, two players far apart on a busy road: shoot NPCs near the edge
of the shared area from the follower's game. No crash; the log may say "a far ped has no health
part" a few times, but rarely. Near hits (on players and on NPCs close by) must still land: if they
stop, set `health_guard = 0` and report it.

## T14. A rate limit on wanted levels and the other co-op messages (their server pacing)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), 0.0.65 server work
(Agent B): the join backlog of car looks and outfits is paced so it can't stall other events, and
NPC combat and wanted messages have rate limits.

**What vimp had.** Budgets on damage reports (48 a second, R1) and on armed-NPC reports (40 a
second, owner only); looks are passed on at most every 250 ms. Co-op messages (wanted level, quick
chat, summons, mission status, skip votes) were passed on as they came.

**What we did.** A third budget, 10 a second a player, for co-op messages (`COOP_PER_S`); a fair
game reads its wanted level and mission every 500 ms and sends only changes, so it never meets it.

**Not taken: pacing the join backlog.** vimp sends a joiner everything (players, looks, loadouts,
state bags, entities with their details and outfits, time and weather) in one go on the reliable
channel, ahead of anything that happens after. Paced, a live change could overtake an older backlog
entry for the same thing (an entity deleted before its creation arrives, a newer car look replaced
by the older one), which their pacing has to guard against; vimp-net sends it as fast as its window allows.

**Tests.** `coop_messages_have_a_budget_of_their_own` (vimp-server).

**In game.** Nothing to see: wanted levels, quick chat and summons work as before.

## T15. Pedestrians run from another player's gunfire (their A116 NPC scare)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A116 notes: the game's
people don't react to another player's gunfire, because on each screen that player is a ped the mod
made and its shots are scripted bullets; the game raises none of the events its own player's shots
do. The world host gives the pedestrians on foot within 30 m of such a shot the game's flee task
away from the shooter's body (TASK_FLEE_PED, up to 12 a shot, each at most once in 15 s); the
others see them run through the copies. They do the same for the people in front of a gun another
player points their way.

**What vimp had.** Shots replayed from the shooter's copy, and nothing else: people stood around.

**What we did.** When another player's shot is replayed, at most once a second for each shooter,
this game's own pedestrians on foot within 30 m of the copy's muzzle are given TASK_FLEE_PED away
from the copy (`LarpGame::scare_peds`: found with GET_CLOSEST_PED at the shot and at 8 points on rings of 10
and 20 m, as population sampling finds peds, so never a copy or a player and never a listing of
every ped; up to 12; each at most once in 15 s; the task part checked first, as for every task we give). It runs in
every game, so with shared population the host's people run and the followers see their copies
do so, and without it each game's own people run. The call is as theirs on this build, not yet seen
in vimp: `npc_scare = 0` in vimp.ini turns it off. The pointed-gun rule is not taken (a cone test on
every aim update; the gunfire rule covers the common case).

**Tests.** `another_players_gunfire_sends_pedestrians_running` (loopback): a burst from Ann sends the
pedestrian near her copy at Bob's running once; one 80 m off and one in a car are left alone.

**In game.** Another player fires in a street: the people around them run off on your screen, as
they would from your own shots.

## T16. A long teleport waits for the ground (their teleport menu)

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), the F8 teleport menu
(to a player or a named place, A74 notes): far teleports wait for the destination's collision to
load and land on its ground, instead of dropping the player through a world not loaded yet.

**What vimp had.** `/tp`, `/summon` (with the other player's consent) and scripts' teleports, all
straight to the spot: far away, the ground there may not be loaded yet.

**What we did** (`Client::teleport`, for `/tp` and `/summon`; a script's own teleport is left as
it asked, so a freeze it set is never undone): a teleport of more than 150 m holds the player where it lands
(FREEZE_ENTITY_POSITION, called as the title's scripts call it) until the game says the collision
around it is loaded (HAS_COLLISION_LOADED_AROUND_ENTITY, the entity's two cells as at the title's
call sites), at most 10 s, then lets go; the log says how long it took. Leaving the session lets go at once. Not yet seen in
game: `teleport_wait = 0` in vimp.ini turns it off. Named places are not taken:
their list is a file each tester points at, and none ships with ReVIved.

**Tests.** `coop_quick_chat_teleport_and_summon` (loopback) now has Bob, summoned 450 m away with the
ground not loaded, held there until it is, and let go when he leaves while held.

**In game.** `/tp` to a friend across the map: you stand still for a moment where you land, then
walk normally ("teleport landed after N s" in the log), never falling through the street.

## T17. A pedestrian knocked down is down on every screen (their A112 "down")

**What they found.** [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP), A112 and 0.0.72: a
pedestrian knocked over or shot and lying wounded got up and walked off on the other screens; they
send "down" with each ped and put copies down with the knocked-out task ("shot down stays down").

**What vimp had.** An NPC copy followed its original's position and died with it, but a living
original lying on the ground was walked to on the other screens by a standing copy.

**What we did.** `entity_flags::DOWN` (a spare bit of the state's flags: no protocol change): a ped
of ours that is ragdolling (IS_PED_RAGDOLL, as the title's scripts call it; asked only of a ped
with its task part, so never of a far, simplified one) is sent as down. A copy whose original is
down is knocked down (`ped_down`: TASK_KNOCKED_OUT, already guarded) and not walked meanwhile;
it gets up when the original does. Not yet seen in game: `npc_down = 0` in vimp.ini turns the
sending off.

**Tests.** `a_knocked_down_npc_is_down_on_every_screen` (loopback).

**In game.** Shared population on: knock a pedestrian over with a car or a punch on the host's
screen; the other player sees it go down and get up at the same time.
