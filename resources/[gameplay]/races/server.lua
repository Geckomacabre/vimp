-- races (vimp), server: the saved races (races.json in this resource's folder), one race at a time (lobby, grid,
-- countdown, progress, results). Clients report their own progress; the player who opened the race also runs the
-- AI racers and reports theirs. Times are the server's clock, so a slow link only shifts when a pass is seen.

local FILE = 'races.json'
local races = {}      -- name -> { name, author, start = {x,y,z,h}, checkpoints = {{x,y,z}, ...}, laps }
local current = nil   -- the race being run (see openRace)

local function say(target, msg)
  TriggerClientEvent('chat:addMessage', target, { args = { 'races', msg } })
end

local function load()
  local text = LoadResourceFile(GetCurrentResourceName(), FILE)
  if text and #text > 0 then
    local ok, t = pcall(json.decode, text)
    if ok and type(t) == 'table' then races = t end
  end
  local n = 0
  for _ in pairs(races) do n = n + 1 end
  print(('races: %d saved race(s)'):format(n))
end

local function persist()
  SaveResourceFile(GetCurrentResourceName(), FILE, json.encode(races), -1)
end

local function num(v, d) v = tonumber(v) return v and (v + 0.0) or d end

-- A race as a client sent it, checked and cleaned; nil and a reason when it is not usable.
local function clean(def, author)
  if type(def) ~= 'table' then return nil, 'no race' end
  local name = tostring(def.name or ''):gsub('[^%w %-_]', ''):sub(1, 32)
  if name == '' then return nil, 'the race needs a name' end
  local s = def.start
  if type(s) ~= 'table' then return nil, 'no start (drive to it, then /race start)' end
  local cps = {}
  for _, c in ipairs(def.checkpoints or {}) do
    if type(c) == 'table' then cps[#cps + 1] = { x = num(c.x, 0.0), y = num(c.y, 0.0), z = num(c.z, 0.0) } end
    if #cps >= 200 then break end
  end
  if #cps < 2 then return nil, 'a race needs at least 2 checkpoints' end
  local laps = math.max(1, math.min(RaceConfig.maxLaps, math.floor(tonumber(def.laps) or 1)))
  return {
    name = name, author = author,
    start = { x = num(s.x, 0.0), y = num(s.y, 0.0), z = num(s.z, 0.0), h = num(s.h, 0.0) },
    checkpoints = cps, laps = laps,
  }
end

local function summaries()
  local list = {}
  for name, r in pairs(races) do list[#list + 1] = { name = name, author = r.author, checkpoints = #r.checkpoints, laps = r.laps } end
  table.sort(list, function(a, b) return a.name:lower() < b.name:lower() end)
  return list
end

-- ------------------------------------------------------------------ standings

local function entries()
  local list = {}
  if not current then return list end
  for id, p in pairs(current.players) do list[#list + 1] = { key = 'p' .. id, id = id, name = p.name, e = p, ai = false } end
  for i, a in pairs(current.ai) do list[#list + 1] = { key = 'a' .. i, id = i, name = a.name, e = a, ai = true } end
  table.sort(list, function(a, b)
    local fa, fb = a.e.finished, b.e.finished
    if fa and fb then return fa < fb end
    if fa or fb then return fa ~= nil end
    if a.e.score ~= b.e.score then return a.e.score > b.e.score end
    return (a.e.lastPass or 0) < (b.e.lastPass or 0)
  end)
  return list
end

local function standings()
  local out = {}
  for pos, x in ipairs(entries()) do
    out[#out + 1] = { pos = pos, name = x.name, ai = x.ai, id = x.id, lap = x.e.lap, cp = x.e.cp, finished = x.e.finished, out = x.e.out }
  end
  return out
end

local function everyone(name, ...)
  if not current then return end
  for id in pairs(current.players) do TriggerClientEvent(name, id, ...) end
end

local function endRace(why)
  if not current then return end
  local res = standings()
  everyone('races:ended', why, res)
  for _, r in ipairs(res) do
    if r.finished then
      say(-1, ('%d. %s  %s'):format(r.pos, r.name, RaceFormatTime(r.finished)))
    end
  end
  print(('races: %s ended (%s)'):format(current.def.name, why))
  current = nil
end

-- ------------------------------------------------------------------ lobby

local function openRace(src, name, laps, ai, skill)
  if current then return say(src, ('a race is already open: %s (/race join, or the opener can /race stop)'):format(current.def.name)) end
  local def = races[name]
  if not def then
    -- Case-insensitive match.
    for n, r in pairs(races) do if n:lower() == tostring(name):lower() then def = r break end end
  end
  if not def then return say(src, ('no race called "%s" (/race list)'):format(tostring(name))) end
  laps = math.max(1, math.min(RaceConfig.maxLaps, math.floor(tonumber(laps) or def.laps or 1)))
  ai = math.max(0, math.min(RaceConfig.maxAi, math.floor(tonumber(ai) or RaceConfig.defaultAi)))
  skill = RaceConfig.skills[skill] and skill or 'normal'
  current = {
    def = def, laps = laps, aiCount = ai, skill = skill, host = src, phase = 'lobby',
    players = {}, ai = {}, startAt = 0, firstFinish = nil,
  }
  current.players[src] = { name = GetPlayerName(src) or ('player ' .. src), lap = 1, cp = 1, score = 0 }
  say(-1, ('%s opened the race "%s" (%d checkpoints, %d lap(s), %d AI, %s). /race join to enter; %s starts it with /race go.')
    :format(current.players[src].name, def.name, #def.checkpoints, laps, ai, skill, current.players[src].name))
end

local function joinRace(src)
  if not current then return say(src, 'no race is open (/race host <name>)') end
  if current.phase ~= 'lobby' then return say(src, 'the race has already started') end
  if current.players[src] then return say(src, 'you are in already') end
  local n = 0
  for _ in pairs(current.players) do n = n + 1 end
  if n + current.aiCount >= 16 then return say(src, 'the grid is full') end
  current.players[src] = { name = GetPlayerName(src) or ('player ' .. src), lap = 1, cp = 1, score = 0 }
  say(-1, ('%s joined the race "%s"'):format(current.players[src].name, current.def.name))
end

local function leaveRace(src, why)
  if not current or not current.players[src] then return end
  local name = current.players[src].name
  current.players[src] = nil
  TriggerClientEvent('races:ended', src, why or 'you left', {})
  if src == current.host then
    -- The opener runs the AI: without them the race ends.
    endRace(name .. ' (who opened it) left')
    return
  end
  say(-1, ('%s left the race'):format(name))
  if next(current.players) == nil then endRace('everyone left') end
end

local function goRace(src)
  if not current then return say(src, 'no race is open') end
  if src ~= current.host then return say(src, 'only the player who opened the race can start it') end
  if current.phase ~= 'lobby' then return say(src, 'it has started already') end
  local def = current.def
  -- Grid: players first (the opener on pole), then the AI.
  local order = { src }
  for id in pairs(current.players) do if id ~= src then order[#order + 1] = id end end
  local slot = 0
  local aiSetup = {}
  for _, id in ipairs(order) do
    slot = slot + 1
    current.players[id].slot = slot
  end
  for i = 1, current.aiCount do
    slot = slot + 1
    local car = RaceConfig.aiCars[((i - 1) % #RaceConfig.aiCars) + 1]
    local driver = RaceConfig.aiDrivers[((i - 1) % #RaceConfig.aiDrivers) + 1]
    current.ai[i] = { name = ('AI %d (%s)'):format(i, car), slot = slot, lap = 1, cp = 1, score = 0 }
    aiSetup[#aiSetup + 1] = { i = i, slot = slot, car = car, driver = driver }
  end
  current.phase = 'grid'
  -- Five seconds to put everyone on the grid, then the countdown.
  local lead = 5000 + RaceConfig.countdown * 1000
  current.startAt = GetGameTimer() + lead
  for id, p in pairs(current.players) do
    TriggerClientEvent('races:setup', id, {
      race = def, laps = current.laps, slot = p.slot, startIn = lead, skill = current.skill,
      ai = (id == current.host) and aiSetup or {},
    })
  end
  say(-1, ('"%s" starts in %d s'):format(def.name, math.floor(lead / 1000)))
end

-- ------------------------------------------------------------------ progress

local function passed(e, lap, cp)
  if not current or current.phase == 'done' then return end
  local ncp = #current.def.checkpoints
  lap = math.floor(tonumber(lap) or 1)
  cp = math.floor(tonumber(cp) or 1)
  local score = RaceScore(lap, cp, ncp)
  if score <= (e.score or 0) and not (lap > current.laps) then return end
  e.lap, e.cp, e.score, e.lastPass = lap, cp, score, GetGameTimer()
  if current.phase == 'grid' and GetGameTimer() >= current.startAt then current.phase = 'running' end
  -- Finished: past the last checkpoint of the last lap (the client sends lap = laps + 1).
  if lap > current.laps and not e.finished then
    e.finished = math.max(0, GetGameTimer() - current.startAt)
    if not current.firstFinish then
      current.firstFinish = GetGameTimer()
      say(-1, ('%s wins "%s" in %s'):format(e.name, current.def.name, RaceFormatTime(e.finished)))
    end
  end
end

local function humansDone()
  for _, p in pairs(current.players) do if not p.finished and not p.out then return false end end
  return true
end

-- ------------------------------------------------------------------ events

RegisterNetEvent('races:requestList', function()
  TriggerClientEvent('races:list', source, summaries())
end)

RegisterNetEvent('races:save', function(def)
  local src = source
  local r, why = clean(def, GetPlayerName(src) or ('player ' .. src))
  if not r then return say(src, 'not saved: ' .. why) end
  local old = races[r.name]
  if old and old.author ~= r.author and not IsPlayerAceAllowed(src, 'command') then
    return say(src, ('"%s" is %s\'s race: pick another name'):format(r.name, old.author))
  end
  races[r.name] = r
  persist()
  say(src, ('saved "%s": %d checkpoints, %d lap(s)'):format(r.name, #r.checkpoints, r.laps))
  print(('races: %s saved %s'):format(r.author, r.name))
end)

RegisterNetEvent('races:delete', function(name)
  local src = source
  local r = races[tostring(name)]
  if not r then return say(src, 'no such race') end
  if r.author ~= GetPlayerName(src) and not IsPlayerAceAllowed(src, 'command') then return say(src, 'only its author can delete it') end
  races[r.name] = nil
  persist()
  say(src, ('deleted "%s"'):format(r.name))
end)

RegisterNetEvent('races:fetch', function(name)
  local src = source
  local r = races[tostring(name)]
  if not r then return say(src, 'no such race') end
  TriggerClientEvent('races:fetched', src, r)
end)

RegisterNetEvent('races:host', function(name, laps, ai, skill) openRace(source, tostring(name or ''), laps, ai, skill) end)
RegisterNetEvent('races:join', function() joinRace(source) end)
RegisterNetEvent('races:leave', function() leaveRace(source, 'you left') end)
RegisterNetEvent('races:go', function() goRace(source) end)

RegisterNetEvent('races:stop', function()
  local src = source
  if not current then return end
  if src ~= current.host and not IsPlayerAceAllowed(src, 'command') then return say(src, 'only the opener can stop it') end
  endRace('stopped by ' .. (GetPlayerName(src) or 'the opener'))
end)

RegisterNetEvent('races:progress', function(lap, cp)
  local src = source
  if current and current.players[src] then passed(current.players[src], lap, cp) end
end)

RegisterNetEvent('races:aiProgress', function(i, lap, cp)
  local src = source
  if current and src == current.host and current.ai[tonumber(i)] then passed(current.ai[tonumber(i)], lap, cp) end
end)

-- An AI racer that could not be made (or a player whose car could not be) leaves the standings.
RegisterNetEvent('races:out', function(i)
  local src = source
  if not current then return end
  if i and src == current.host and current.ai[tonumber(i)] then
    current.ai[tonumber(i)].out = true
  elseif not i and current.players[src] then
    current.players[src].out = true
  end
end)

AddEventHandler('playerDropped', function()
  leaveRace(source, 'dropped')
end)

-- Standings twice a second while a race runs; the end when everyone is in, or the grace time is up.
CreateThread(function()
  while true do
    Wait(500)
    if current and current.phase ~= 'lobby' then
      everyone('races:standings', standings())
      if current and current.firstFinish then
        -- Everyone in, or every player in and 15 s for the AI still on the way, or the grace time is up.
        local t = GetGameTimer()
        if humansDone() then
          current.humansDoneAt = current.humansDoneAt or t
        else
          current.humansDoneAt = nil
        end
        local allIn = current.humansDoneAt ~= nil
        for _, a in pairs(current.ai) do if not a.finished and not a.out then allIn = false end end
        if allIn or (current.humansDoneAt and t - current.humansDoneAt > 15000) or t - current.firstFinish > RaceConfig.finishGrace * 1000 then
          endRace('finished')
        end
      end
    end
  end
end)

load()
