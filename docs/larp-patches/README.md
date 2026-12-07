# Proposed Larp patches

None are needed for what vimp does today. vimp uses only what Larp already offers to plugins:

- Script Hook VI SDK table (ABI 1.5+): natives by name, a script fiber, key events.
- `LarpApi` version 2: `menu_show`/`hud_show` panels, `hold_input`, `script_call`/`script_unpin`
  (entity creation); version 5's `hold_keys` when present (keyboard-only hold, so a controller
  keeps playing while chat is open).

Things a future patch could add, if wanted (not written: each needs research on the title
first, and Larp's trees are maintained elsewhere):

1. Ped movement tasks through `script_call` (a wrapper like the creation ones for the
   title's go-to / move-network tasks), so remote players walk and run with animations instead
   of being placed each frame.
2. A plugin callback that keeps running while the title pauses its script ticks (pause menu,
   loading), so a client's heartbeats continue; until then a client paused for more than 10 s
   is timed out by the server.
3. A browser surface in the overlay (CEF or similar) for full HTML NUI; vimp's NUI-lite pages
   cover simple menus without it.
