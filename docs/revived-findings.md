# What vimp took from ReVIved-MP

[ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP) (DerpyLeader, GPL-3.0) is another GTA VI
free-roam mod on larp. Its author offered to collaborate. vimp uses its **findings** only (which
game tables, commands, argument layouts, limits and orders of operations), written again in vimp's
own code. No ReVIved code is copied.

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
not from a direct engine call. The title's only maker of vehicles from parameters is its vehicle
spawner, which runs the post-create step for each request it made, so vimp's cars should leave the
table by themselves. Rather than trust that, `crates/vimp-asi/src/pending.rs`:
- reads the table; no new vehicle is asked for while 60 or more are listed (a log line says so);
- checks each car vimp made 3 s after it appeared, and before vimp deletes one: if it is still
  listed it is taken off with the title's own remove (0x3F30D40, the call its post-create step
  ends with), and a log line says so;
- logs a new high of the table at 10 or more entries.

**Their second limit** (README "Achievements log", 0.0.70 to 0.0.71): asking for a script reference
for every nearby object filled a fixed pool and the title stopped itself. vimp's `share_props`
lists every object through larp's `world_get_all`, which makes a reference per object. larp's walk
already keeps a reserve of that pool (half of it for objects), and some larp builds cannot list at
all, so vimp cannot run it dry; but the references stay until the objects go. vimp now reads the
pool (pointer at 0x98F84A0, capacity +0x0C, in use +0x10) and skips object listings while more than
half of it is in use (one log line). Population scans list peds and vehicles only, as before.

**Tests:** `pending::tests` (the table read from bytes, bounded at its capacity, an overrun
reported full, another layout refused; the pool header read).

**In game:** a session on a busy road with `shared_population = 1`: `vimp.log` should have no
"still in the game's table" lines (if it has some, the title does not finish vimp's cars and the
remove is what keeps the game alive) and no "next car waits". With `share_props = 1`, note whether
the "script references are N% used" line appears.
