-- races (vimp), client: the race creator, racing (checkpoints, blips, countdown, position), and the AI racers when
-- you opened the race. Everything is typed in chat (T): /race help.
--
-- Native layouts are the title build's, from the game's own scripts (docs/race-research.md): an entity is two cells
-- (Citizen.Entity), a vector3 two, floats are written with a decimal point (35.0, or + 0.0), and booleans of natives
-- vimp has no signature for are passed as 1 / 0. REMOVE_BLIP takes the blip's address the game's scripts:
-- Native.MAP.REMOVE_BLIP(Vm.Address(locals, 1))), so it gets a pointer.

local N = Citizen.InvokeNative
local E = Citizen.Entity

local creator = nil   -- { name, start, checkpoints, laps, blips = {}, auto = metres or nil, lastAuto }
local race = nil      -- see setup
local results = nil   -- { lines, untilMs } after a race
local canProject = pcall(function() return GetScreenCoordFromWorldCoord end) and GetScreenCoordFromWorldCoord ~= nil

local function chat(msg) TriggerEvent('chat:addMessage', { args = { 'races', msg } }) end
local function now() return GetGameTimer() end
local function f(v) return (tonumber(v) or 0) + 0.0 end

local function dist(a, b)
  local dx, dy, dz = a.x - b.x, a.y - b.y, (a.z or 0) - (b.z or 0)
  return math.sqrt(dx * dx + dy * dy + dz * dz * 0.25)
end

local function myPed() return PlayerPedId() end
local function myVehicle()
  local v = GetVehiclePedIsIn(myPed(), false)
  if v and v ~= 0 then return v end
  return 0
end
local function here()
  local v = myVehicle()
  local e = v ~= 0 and v or myPed()
  local c = GetEntityCoords(e)
  return { x = f(c.x), y = f(c.y), z = f(c.z), h = f(GetEntityHeading(e)) }
end

-- ------------------------------------------------------------------ blips

-- BLIP_ADD_FOR_COORDS(style, coord) with the objective style the scripts use (0x1857A152 = joaat "BLIP_STYLE_OBJECTIVE");
-- the modifier 0xDA5E1F53 they add next marks the main one (it may also draw the GPS route; not confirmed).
local function addBlip(c, main)
  local ok, b = pcall(N, 'BLIP_ADD_FOR_COORDS', 0x1857A152, vector3(f(c.x), f(c.y), f(c.z)), Citizen.ResultAsLong())
  if not ok or not b or b == 0 then return nil end
  if main then pcall(N, 'BLIP_ADD_MODIFIER', b, 0xDA5E1F53) end
  return b
end
local function removeBlip(b)
  if b and b ~= 0 then pcall(N, 'REMOVE_BLIP', Citizen.PointerValueIntInitialized(b)) end
end
local function moveBlip(b, c)
  if b and b ~= 0 then pcall(N, 'SET_BLIP_COORDS', b, vector3(f(c.x), f(c.y), f(c.z))) end
end

-- ------------------------------------------------------------------ entities

local function waitExists(h, ms)
  local t = now() + ms
  while now() < t do
    if h and h ~= 0 and DoesEntityExist(h) then return true end
    Wait(100)
  end
  return false
end

local function place(veh, slot)
  SetEntityCoords(veh, slot.x, slot.y, slot.z, false, false, false, false)
  SetEntityHeading(veh, f(slot.h))
end

local function freeze(veh, on)
  if veh and veh ~= 0 then FreezeEntityPosition(veh, on and true or false) end
end

local function deleteEntity(h)
  if h and h ~= 0 then DeleteEntity(h) end
end

-- ------------------------------------------------------------------ the creator

local function creatorBlips()
  if not creator then return end
  for _, b in ipairs(creator.blips) do removeBlip(b) end
  creator.blips = {}
  for i, c in ipairs(creator.checkpoints) do creator.blips[i] = addBlip(c, false) end
end

local function creatorStop()
  if not creator then return end
  for _, b in ipairs(creator.blips) do removeBlip(b) end
  creator = nil
end

local function addCheckpoint()
  local p = here()
  creator.checkpoints[#creator.checkpoints + 1] = { x = p.x, y = p.y, z = p.z }
  creator.blips[#creator.checkpoints] = addBlip(p, false)
  creator.lastAuto = p
  chat(('checkpoint %d added'):format(#creator.checkpoints))
end

-- ------------------------------------------------------------------ racing

local function targetOf(r, cp) return r.def.checkpoints[cp] end

local function nextOf(lap, cp, ncp, laps)
  cp = cp + 1
  if cp > ncp then
    lap = lap + 1
    cp = 1
  end
  return lap, cp, lap > laps
end

local function aiTask(a)
  local r = race
  if not r or a.done then return end
  local c = targetOf(r, a.cp)
  local cfg = RaceConfig.ai
  N('TASK_VEHICLE_DRIVE_TO_DESTINATION', E(a.ped), E(a.veh), vector3(f(c.x), f(c.y), f(c.z)), f(cfg.speed * r.speedScale),
    cfg.style, cfg.mode, f(cfg.stopRange), f(cfg.straight), 0, 0)
  -- The look-ahead the scripts queue after a drive task (0xC56DC...:41166): the checkpoint after this one.
  local lap2, cp2, fin = nextOf(a.lap, a.cp, r.ncp, r.laps)
  if not fin then
    local c2 = targetOf(r, cp2)
    pcall(N, '_TASK_VEHICLE_ADD_NEXT_DESTINATION', E(a.veh), vector3(f(c2.x), f(c2.y), f(c2.z)))
  end
  a.taskedAt = now()
end

local function makeAi(r, s)
  local slot = RaceGridSlot(r.def.start, s.slot)
  local veh = CreateVehicle(s.car, slot.x, slot.y, slot.z, slot.h, true)
  local ped = CreatePed(4, s.driver, slot.x, slot.y, slot.z + 2.0, slot.h, false)
  local okV = waitExists(veh, 8000)
  local okP = okV and waitExists(ped, 8000)
  if not (okV and okP) then
    deleteEntity(ped)
    deleteEntity(veh)
    TriggerServerEvent('races:out', s.i)
    chat(('AI %d (%s) could not be made: it sits this one out'):format(s.i, s.car))
    return nil
  end
  SetPedIntoVehicle(ped, veh, -1)
  SetBlockingOfNonTemporaryEvents(ped, true)
  -- As the race scripts set racers up the game's scripts; the game's scripts.
  pcall(N, 'SET_DRIVER_ABILITY', E(ped), f(r.skill))
  pcall(N, 'SET_DRIVER_RACING_MODIFIER', E(ped), f(r.skill))
  pcall(N, 'SET_DRIVER_AGGRESSIVENESS', E(ped), 1.0)
  pcall(N, 'SET_PED_KEEP_TASK', E(ped), 1)
  pcall(N, 'SET_VEHICLE_IS_RACING', E(veh), 1)
  place(veh, slot)
  freeze(veh, true)
  return { i = s.i, veh = veh, ped = ped, lap = 1, cp = 1, done = false, lastMove = now(), taskedAt = 0, stuckFixes = 0 }
end

local function cleanupRace()
  if not race then return end
  removeBlip(race.blip)
  removeBlip(race.blip2)
  for _, a in pairs(race.ai) do
    deleteEntity(a.ped)
    deleteEntity(a.veh)
  end
  freeze(race.veh, false)
  race = nil
end

local function myPosition()
  if not race or not race.standings then return nil, nil end
  local me = GetPlayerServerId(PlayerId())
  for _, s in ipairs(race.standings) do
    if not s.ai and s.id == me then return s.pos, #race.standings end
  end
  return nil, #race.standings
end

RegisterNetEvent('races:setup', function(setup)
  creatorStop()
  cleanupRace()
  results = nil
  local def = setup.race
  local skill = RaceConfig.skills[setup.skill] or RaceConfig.skills.normal
  race = {
    def = def, laps = math.max(1, tonumber(setup.laps) or 1), ncp = #def.checkpoints, slot = setup.slot,
    startAt = now() + (tonumber(setup.startIn) or 8000), lap = 1, cp = 1, finished = false, finishMs = nil,
    ai = {}, standings = nil, veh = 0, blip = nil, blip2 = nil, skill = skill, speedScale = 0.7 + 0.3 * skill,
    started = false,
  }
  local r = race
  chat(('"%s": %d checkpoints, %d lap(s). To the grid...'):format(def.name, r.ncp, r.laps))
  CreateThread(function()
    -- Your car: the one you are in, or a new one.
    local slot = RaceGridSlot(def.start, r.slot)
    local veh = myVehicle()
    if veh == 0 then
      veh = CreateVehicle(RaceConfig.playerCar, slot.x, slot.y, slot.z, slot.h, true)
      if waitExists(veh, 8000) then
        TaskWarpPedIntoVehicle(myPed(), veh, -1)
      else
        chat('could not make you a car: get in one and /race join the next race')
        TriggerServerEvent('races:out')
        veh = 0
      end
    end
    if race ~= r then return end
    r.veh = veh
    if veh ~= 0 then
      place(veh, slot)
      freeze(veh, true)
    end
    -- The AI racers (only the player who opened the race runs them).
    for _, s in ipairs(setup.ai or {}) do
      if race ~= r then return end
      local a = makeAi(r, s)
      if a then r.ai[a.i] = a end
    end
    r.blip = addBlip(targetOf(r, 1), true)
    if r.ncp >= 2 then r.blip2 = addBlip(targetOf(r, 2), false) end
  end)
end)

local function startRacing(r)
  r.started = true
  freeze(r.veh, false)
  for _, a in pairs(r.ai) do
    freeze(a.veh, false)
    a.lastMove = now()
    aiTask(a)
  end
end

local function playerPassed(r)
  local lap, cp, fin = nextOf(r.lap, r.cp, r.ncp, r.laps)
  r.lap, r.cp = lap, cp
  TriggerServerEvent('races:progress', lap, cp)
  if fin then
    r.finished = true
    r.finishMs = now() - r.startAt
    removeBlip(r.blip)
    removeBlip(r.blip2)
    r.blip, r.blip2 = nil, nil
    chat(('finished in %s'):format(RaceFormatTime(r.finishMs)))
    return
  end
  moveBlip(r.blip, targetOf(r, cp))
  local _, cp2, fin2 = nextOf(lap, cp, r.ncp, r.laps)
  if fin2 then
    removeBlip(r.blip2)
    r.blip2 = nil
  else
    moveBlip(r.blip2, targetOf(r, cp2))
  end
end

local function aiPassed(r, a)
  local lap, cp, fin = nextOf(a.lap, a.cp, r.ncp, r.laps)
  a.lap, a.cp = lap, cp
  TriggerServerEvent('races:aiProgress', a.i, lap, cp)
  if fin then
    a.done = true
    return
  end
  aiTask(a)
end

-- An AI car that has not moved for 6 s is given its checkpoint again; after 15 s it is put back on the last one it
-- passed, facing the next.
local function aiUnstick(r, a, c)
  if (GetEntitySpeed(a.veh) or 0) > 2.0 then
    a.lastMove = now()
    return
  end
  local still = now() - a.lastMove
  if still > 15000 then
    local prevCp = a.cp - 1
    if prevCp < 1 then prevCp = (a.lap > 1) and r.ncp or 0 end
    local from = prevCp >= 1 and targetOf(r, prevCp) or r.def.start
    local h = math.deg(math.atan(-(c.x - from.x), c.y - from.y))
    place(a.veh, { x = from.x, y = from.y, z = from.z + 0.5, h = h })
    a.lastMove = now()
    aiTask(a)
  elseif still > 6000 and now() - a.taskedAt > 5000 then
    aiTask(a)
  end
end

-- Progress, ten times a second.
CreateThread(function()
  while true do
    Wait(100)
    local r = race
    if r then
      if not r.started and now() >= r.startAt then startRacing(r) end
      if r.started and not r.finished then
        local c = targetOf(r, r.cp)
        local p = here()
        if dist(p, c) < RaceConfig.radius then playerPassed(r) end
      end
      if r.started then
        for _, a in pairs(r.ai) do
          if not a.done and DoesEntityExist(a.veh) then
            local c = targetOf(r, a.cp)
            local p = GetEntityCoords(a.veh)
            if dist({ x = p.x, y = p.y, z = p.z }, c) < RaceConfig.radius then
              aiPassed(r, a)
            else
              aiUnstick(r, a, c)
            end
          end
        end
      end
    end
    -- The creator's auto mode: a checkpoint every N metres while you drive.
    if creator and creator.auto then
      local p = here()
      if not creator.lastAuto or dist(p, creator.lastAuto) >= creator.auto then addCheckpoint() end
    end
  end
end)

-- ------------------------------------------------------------------ the screen

local function text(s, x, y, scale, colour, align)
  N('UI_DRAW_TEXT', s, f(x), f(y), f(scale), 0, colour or 0xFFFFFFE6, align or 1)
end

local function label3d(c, s)
  if not canProject then return end
  local on, x, y = GetScreenCoordFromWorldCoord(vector3(f(c.x), f(c.y), f(c.z) + 3.0), Citizen.PointerValueFloat(), Citizen.PointerValueFloat())
  if on then text(s, x, y, 0.4, 0xFFD24AE6, 1) end
end

CreateThread(function()
  while true do
    Wait(0)
    local r = race
    if r then
      local t = now()
      if not r.started then
        local left = math.ceil((r.startAt - t) / 1000)
        if left <= RaceConfig.countdown then text(tostring(math.max(1, left)), 0.5, 0.32, 1.6, 0xFFD24AFF, 1)
        else text('to the grid...', 0.5, 0.32, 0.6, 0xFFFFFFE6, 1) end
      elseif t - r.startAt < 1500 then
        text('GO!', 0.5, 0.32, 1.6, 0x5AFF5AFF, 1)
      end
      local pos, of = myPosition()
      local elapsed = r.finished and r.finishMs or math.max(0, t - r.startAt)
      local cpShown = r.finished and r.ncp or r.cp
      text(('POS %s/%s   LAP %d/%d   CP %d/%d   %s'):format(pos or '-', of or '-', math.min(r.lap, r.laps), r.laps, cpShown, r.ncp,
        RaceFormatTime(r.started and elapsed or 0)), 0.5, 0.04, 0.5, 0xFFFFFFF0, 1)
      if r.standings then
        for i, s in ipairs(r.standings) do
          if i > 10 then break end
          local tail = s.finished and RaceFormatTime(s.finished) or (s.out and 'out' or ('lap %d'):format(math.min(s.lap or 1, r.laps)))
          text(('%d. %s  %s'):format(s.pos, s.name, tail), 0.80, 0.20 + i * 0.028, 0.33, s.ai and 0xC8C8C8E6 or 0xFFFFFFF0, 0)
        end
      end
      if r.started and not r.finished then
        local c = targetOf(r, r.cp)
        local p = here()
        label3d(c, ('CP %d  %d m'):format(r.cp, math.floor(dist(p, c))))
      end
    elseif creator then
      local n = #creator.checkpoints
      text(('RACE CREATOR: %s   start %s   %d checkpoint(s)   %d lap(s)%s'):format(creator.name, creator.start and 'set' or 'NOT SET', n,
        creator.laps, creator.auto and ('   auto every %d m'):format(creator.auto) or ''), 0.5, 0.04, 0.45, 0xFFD24AF0, 1)
      text('/race start   /race cp   /race auto <m>   /race undo   /race laps <n>   /race save   /race cancel', 0.5, 0.075, 0.33, 0xFFFFFFC8, 1)
      for i, c in ipairs(creator.checkpoints) do label3d(c, ('CP %d'):format(i)) end
      if creator.start then label3d(creator.start, 'START') end
    elseif results and now() < results.untilMs then
      text('RESULTS', 0.5, 0.20, 0.6, 0xFFD24AF0, 1)
      for i, line in ipairs(results.lines) do
        if i > 12 then break end
        text(line, 0.5, 0.23 + i * 0.03, 0.4, 0xFFFFFFF0, 1)
      end
    end
  end
end)

RegisterNetEvent('races:standings', function(list)
  if race then race.standings = list end
end)

RegisterNetEvent('races:ended', function(why, list)
  cleanupRace()
  local lines = {}
  for _, s in ipairs(list or {}) do
    lines[#lines + 1] = ('%d. %s   %s'):format(s.pos, s.name, s.finished and RaceFormatTime(s.finished) or (s.out and 'out' or 'DNF'))
  end
  if #lines > 0 then results = { lines = lines, untilMs = now() + 15000 } end
  chat('race over: ' .. tostring(why))
end)

RegisterNetEvent('races:list', function(list)
  if #list == 0 then return chat('no saved races yet: /race new <name>') end
  for _, r in ipairs(list) do chat(('%s  (%d checkpoints, %d lap(s), by %s)'):format(r.name, r.checkpoints, r.laps, r.author or '?')) end
end)

RegisterNetEvent('races:fetched', function(def)
  creatorStop()
  creator = { name = def.name, start = def.start, checkpoints = def.checkpoints, laps = def.laps or 1, blips = {} }
  creatorBlips()
  chat(('editing "%s": /race save when done'):format(def.name))
end)

-- ------------------------------------------------------------------ /race

local help = {
  'make:  /race new <name>, drive to the start: /race start, then each checkpoint: /race cp (or /race auto 150),',
  '       /race undo, /race laps <n>, /race save, /race cancel, /race edit <name>',
  'race:  /race list, /race host <name> [laps] [ai 0-7] [easy|normal|hard], /race join, /race go (opener), /race leave, /race stop',
  'other: /race delete <name>. The last checkpoint is the finish; for laps, put it at the start.',
}

RegisterCommand('race', function(_, args)
  local sub = (args[1] or 'help'):lower()
  if sub == 'help' then
    for _, l in ipairs(help) do chat(l) end
  elseif sub == 'new' then
    local name = table.concat(args, ' ', 2)
    if name == '' then return chat('/race new <name>') end
    if race then return chat('finish or /race leave the race first') end
    creatorStop()
    creator = { name = name, start = nil, checkpoints = {}, laps = 1, blips = {} }
    chat(('making "%s": drive to the start line and type /race start'):format(name))
  elseif sub == 'edit' then
    TriggerServerEvent('races:fetch', table.concat(args, ' ', 2))
  elseif sub == 'start' then
    if not creator then return chat('/race new <name> first') end
    creator.start = here()
    chat('start set here, facing where you face')
  elseif sub == 'cp' then
    if not creator then return chat('/race new <name> first') end
    addCheckpoint()
  elseif sub == 'auto' then
    if not creator then return chat('/race new <name> first') end
    local m = tonumber(args[2])
    if not m or m <= 0 then
      creator.auto = nil
      chat('auto checkpoints off')
    else
      creator.auto = math.max(40, math.floor(m))
      creator.lastAuto = here()
      chat(('a checkpoint every %d m while you drive (/race auto 0 stops)'):format(creator.auto))
    end
  elseif sub == 'undo' then
    if not creator or #creator.checkpoints == 0 then return chat('nothing to undo') end
    removeBlip(creator.blips[#creator.checkpoints])
    creator.blips[#creator.checkpoints] = nil
    creator.checkpoints[#creator.checkpoints] = nil
    chat(('%d checkpoint(s) left'):format(#creator.checkpoints))
  elseif sub == 'laps' then
    if not creator then return chat('/race new <name> first') end
    creator.laps = math.max(1, math.min(RaceConfig.maxLaps, math.floor(tonumber(args[2]) or 1)))
    chat(('%d lap(s)'):format(creator.laps))
  elseif sub == 'save' then
    if not creator then return chat('/race new <name> first') end
    if not creator.start then return chat('set the start first: /race start') end
    if #creator.checkpoints < 2 then return chat('add at least 2 checkpoints') end
    TriggerServerEvent('races:save', { name = creator.name, start = creator.start, checkpoints = creator.checkpoints, laps = creator.laps })
    creatorStop()
  elseif sub == 'cancel' then
    creatorStop()
    chat('creator closed, nothing saved')
  elseif sub == 'list' then
    TriggerServerEvent('races:requestList')
  elseif sub == 'host' then
    -- /race host <name...> [laps] [ai] [skill]: numbers and the skill word are read from the end.
    local rest = { table.unpack(args, 2) }
    local skill
    if rest[#rest] and RaceConfig.skills[rest[#rest]:lower()] then skill = table.remove(rest):lower() end
    local nums = {}
    while #rest > 1 and tonumber(rest[#rest]) and #nums < 2 do table.insert(nums, 1, tonumber(table.remove(rest))) end
    local name = table.concat(rest, ' ')
    if name == '' then return chat('/race host <name> [laps] [ai] [easy|normal|hard]') end
    if creator then creatorStop() end
    TriggerServerEvent('races:host', name, nums[1], nums[2], skill)
  elseif sub == 'join' then
    TriggerServerEvent('races:join')
  elseif sub == 'go' then
    TriggerServerEvent('races:go')
  elseif sub == 'leave' then
    TriggerServerEvent('races:leave')
    cleanupRace()
  elseif sub == 'stop' then
    TriggerServerEvent('races:stop')
  elseif sub == 'delete' then
    TriggerServerEvent('races:delete', table.concat(args, ' ', 2))
  else
    chat('unknown: /race help')
  end
end, false)

AddEventHandler('onResourceStop', function(name)
  if name ~= GetCurrentResourceName() then return end
  creatorStop()
  cleanupRace()
end)
