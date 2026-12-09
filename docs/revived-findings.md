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
- **Damage between players and on NPCs, damage from cars:** theirs is shooter-decides plus "the
  joiner reports the hit, the host fires it into the original from one metre" (A119). A design
  change, not a fact to port; left for a separate task.
- **Vehicle condition** (A114): the same natives vimp already uses (doors, windows, tyres, health
  on the 0-1 scale). Nothing new.
- **NPC outfits as one asset** (A115), **police across players** (A116), **robbery pieces** (A123):
  real findings (dress a copy from the original's outfit asset reference; wanted player hosts its
  area, officers' shots by ammo; two state bits per breakable object at +0xB0 and +0xEE), each a
  feature of its own. `bag.rs` already has the reference reading and streaming the first needs;
  their A126 warns that capturing a ped without its clothing component crashes the game, so that
  needs a component check first.
- **The crash while bodies are rebuilt** (their A107, 0x50B42E7): they saw it when writing asset
  references into an outfit whose assets were not streamed. vimp does not write references; `bag.rs`
  streams before applying.
