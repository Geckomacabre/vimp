# races (vimp)

Make races, save them on the server, and race them against the game's own AI racers and other vimp players. Solo:
host a server alone from the vimp launcher (Host a server) and race the AI. Everything is typed in chat (T).

## Make a race

| | |
|---|---|
| `/race new <name>` | start the creator |
| `/race start` | the start line: where you are, facing where you face (the grid forms behind it) |
| `/race cp` | a checkpoint where you are |
| `/race auto <m>` | a checkpoint every `<m>` metres while you drive (40 at least; `/race auto 0` stops) |
| `/race undo` | remove the last checkpoint |
| `/race laps <n>` | laps (1 = point to point) |
| `/race save` | save it on the server (`races.json` in this folder) |
| `/race cancel` | close the creator without saving |
| `/race edit <name>` | load a saved race into the creator |
| `/race delete <name>` | delete one of your races |

The last checkpoint is the finish line. For a lap race, put it at the start.

## Race

| | |
|---|---|
| `/race list` | saved races |
| `/race host <name> [laps] [ai 0-7] [easy\|normal\|hard]` | open a race (defaults: its laps, 3 AI, normal) |
| `/race join` | enter the open race |
| `/race go` | the opener starts it: everyone goes to the grid, a car is made for whoever is on foot, countdown |
| `/race leave` | leave it |
| `/race stop` | the opener ends it |

On screen: position, lap, checkpoint and time at the top; the standings on the right; the next checkpoint's
distance over it; the next two checkpoints as blips on the map.

## How the AI races

As the game's own race scripts do it (`docs/race-research.md`):
- each racer is set up with SET_DRIVER_ABILITY, SET_DRIVER_RACING_MODIFIER (both from the skill) and
  SET_DRIVER_AGGRESSIVENESS 1.0, SET_PED_KEEP_TASK and SET_VEHICLE_IS_RACING;
- it is sent to the next checkpoint with TASK_VEHICLE_DRIVE_TO_DESTINATION (style 0x104216, as
  the game's scripts, with the one after queued by _TASK_VEHICLE_ADD_NEXT_DESTINATION;
- on reaching a checkpoint it gets the next. A racer stopped for 6 s is given its checkpoint again; after 15 s it
  is put back on the last checkpoint it passed.

The AI runs in the game of the player who opened the race, and only there.

## Not tested in the game yet

Only an offline simulation has run (`tools/races-sim.lua`: the creator, saving, hosting, the grid, countdown,
AI tasks, laps, finish, results, a stuck AI, removing blips). Things the game still has to show:
- that the AI racers drive (the race scripts' drive task called from vimp);
- the blips (and whether the main one draws a GPS route);
- the car models and driver models spawning.

## Known limits

- In multiplayer, other players see the AI cars move without drivers: vimp does not sync a driver in a car yet.
  If an AI car is far (400 m+) from the opener and much nearer another player, vimp may hand it to that player,
  where it has no driver and stops. A vimp change (seat sync, AI pinned to its owner) fixes both.
- No checkpoint markers in the world (none known on this build): a label with the distance floats over the next
  checkpoint instead.
- One race at a time per server.
