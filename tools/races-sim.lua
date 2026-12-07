-- Offline simulation of the races resource (no game, no vimp): runs server.lua and client.lua in two Lua states
-- glued by fake events, a fake clock and fake entities, then drives a race from the creator to the results.
-- Run with any Lua 5.4: lua tools/races-sim.lua "resources/[gameplay]/races". Exits with an error on the first failed check.

local dir = arg and arg[1] or '.'
local clock = 0
local failures = 0
local function check(cond, what)
  if cond then print('PASS ' .. what) else failures = failures + 1 print('FAIL ' .. what) end
end

-- json (enough for the tests): encode tables to Lua source, decode back.
local function ser(v)
  local t = type(v)
  if t == 'table' then
    local parts = {}
    for k, x in pairs(v) do parts[#parts + 1] = '[' .. ser(k) .. ']=' .. ser(x) end
    return '{' .. table.concat(parts, ',') .. '}'
  elseif t == 'string' then return string.format('%q', v)
  else return tostring(v) end
end
local fakejson = { encode = ser, decode = function(s) return load('return ' .. s)() end }

local function deepcopy(v)
  if type(v) ~= 'table' then return v end
  local t = {}
  for k, x in pairs(v) do t[k] = deepcopy(x) end
  return t
end

-- A tiny thread scheduler per state.
local function newEnv(isServer)
  local env = setmetatable({}, { __index = _G })
  env.IS_SERVER = isServer
  env.handlers = {}
  env.threads = {}
  env.json = fakejson
  env.source = 0
  function env.print(...) print((isServer and '[sv] ' or '[cl] ') .. table.concat({ ... }, ' ')) end
  function env.GetGameTimer() return clock end
  function env.Wait(ms) coroutine.yield(ms or 0) end
  function env.CreateThread(fn) env.threads[#env.threads + 1] = { co = coroutine.create(fn), wake = clock } end
  function env.RegisterNetEvent(name, fn) if fn then env.AddEventHandler(name, fn) end end
  function env.AddEventHandler(name, fn) env.handlers[name] = env.handlers[name] or {} table.insert(env.handlers[name], fn) end
  function env.dispatch(name, src, ...)
    local args = deepcopy({ ... })
    for _, fn in ipairs(env.handlers[name] or {}) do
      local co = coroutine.create(function() env.source = src fn(table.unpack(args)) end)
      local ok, w = coroutine.resume(co)
      if not ok then error(name .. ': ' .. tostring(w)) end
      if coroutine.status(co) ~= 'dead' then env.threads[#env.threads + 1] = { co = co, wake = clock + (w or 0) } end
    end
  end
  function env.step()
    local list = env.threads
    env.threads = {}
    local keep = {}
    for _, th in ipairs(list) do
      if coroutine.status(th.co) ~= 'dead' then
        if clock >= th.wake then
          local ok, w = coroutine.resume(th.co)
          if not ok then error((isServer and 'server' or 'client') .. ' thread: ' .. tostring(w)) end
          if coroutine.status(th.co) ~= 'dead' then th.wake = clock + (w or 0) keep[#keep + 1] = th end
        else keep[#keep + 1] = th end
      end
    end
    for _, th in ipairs(env.threads) do keep[#keep + 1] = th end
    env.threads = keep
  end
  return env
end

local sv = newEnv(true)
local cl = newEnv(false)
local chatLines = {}
local files = {}
local net = {} -- queued { to = 'sv'|'cl', name, src, args }

-- Server stubs.
function sv.TriggerClientEvent(name, target, ...) net[#net + 1] = { to = 'cl', name = name, args = { ... } } end
function sv.GetPlayerName(id) return 'Gecko' end
function sv.IsPlayerAceAllowed() return false end
function sv.GetCurrentResourceName() return 'races' end
function sv.LoadResourceFile(_, f) return files[f] end
function sv.SaveResourceFile(_, f, data) files[f] = data return true end

-- Client stubs: one player at `me`, entities in a table.
local me = { x = 0.0, y = 0.0, z = 30.0, h = 0.0 }
local ents = { [1] = { kind = 'ped', pos = me } }
local nextHandle = 100
local inVehicle = 0
local natives = {}
cl.Citizen = {
  InvokeNative = function(name, ...)
    natives[#natives + 1] = { name = name, args = { ... } }
    if name == 'BLIP_ADD_FOR_COORDS' then nextHandle = nextHandle + 1 return nextHandle end
    return 0
  end,
  Entity = function(h) return { entity = h } end,
  ResultAsLong = function() return { result = 'long' } end,
  PointerValueIntInitialized = function(v) return { ptr = v } end,
  PointerValueFloat = function() return { ptr = 0.0 } end,
}
function cl.TriggerEvent(name, msg) if name == 'chat:addMessage' then chatLines[#chatLines + 1] = msg.args[2] print('  chat: ' .. msg.args[2]) end end
function cl.TriggerServerEvent(name, ...) net[#net + 1] = { to = 'sv', name = name, src = 1, args = { ... } } end
function cl.RegisterCommand(name, fn) cl.commands = cl.commands or {} cl.commands[name] = fn end
function cl.GetCurrentResourceName() return 'races' end
function cl.vector3(x, y, z) return { x = x, y = y, z = z } end
function cl.PlayerPedId() return 1 end
function cl.PlayerId() return 0 end
function cl.GetPlayerServerId() return 1 end
function cl.GetVehiclePedIsIn() return inVehicle end
function cl.GetEntityCoords(h) local e = ents[h] return e and { x = e.pos.x, y = e.pos.y, z = e.pos.z } or { x = 0, y = 0, z = 0 } end
function cl.GetEntityHeading(h) local e = ents[h] return e and e.pos.h or 0.0 end
function cl.CreateVehicle(model, x, y, z, h) nextHandle = nextHandle + 1 ents[nextHandle] = { kind = 'veh', model = model, pos = { x = x, y = y, z = z, h = h } } return nextHandle end
function cl.CreatePed(_, model, x, y, z, h) nextHandle = nextHandle + 1 ents[nextHandle] = { kind = 'ped', model = model, pos = { x = x, y = y, z = z, h = h } } return nextHandle end
function cl.DoesEntityExist(h) return ents[h] ~= nil end
function cl.DeleteEntity(h) ents[h] = nil end
function cl.SetEntityCoords(h, x, y, z) if ents[h] then ents[h].pos.x, ents[h].pos.y, ents[h].pos.z = x, y, z end end
function cl.SetEntityHeading(h, hd) if ents[h] then ents[h].pos.h = hd end end
function cl.FreezeEntityPosition(h, on) if ents[h] then ents[h].frozen = on end end
function cl.TaskWarpPedIntoVehicle(_, veh) inVehicle = veh ents[veh].pos = me end
function cl.SetPedIntoVehicle(ped, veh) ents[ped].vehicle = veh end
function cl.SetBlockingOfNonTemporaryEvents() end
function cl.GetEntitySpeed(h) return (ents[h] and ents[h].speed) or 0.0 end
cl.GetScreenCoordFromWorldCoord = function() return true, 0.5, 0.5 end

-- Load the resource into both states.
local function run(env, file)
  local fn = assert(loadfile(dir .. '/' .. file, 't', env))
  fn()
end
run(sv, 'shared.lua') run(sv, 'server.lua')
run(cl, 'shared.lua') run(cl, 'client.lua')

local function pump(ms)
  local target = clock + ms
  repeat
    while #net > 0 do
      local m = table.remove(net, 1)
      if m.to == 'sv' then sv.dispatch(m.name, m.src, table.unpack(m.args))
      elseif m.name == 'chat:addMessage' then cl.TriggerEvent(m.name, m.args[1])
      else cl.dispatch(m.name, 0, table.unpack(m.args)) end
    end
    sv.step() cl.step()
    clock = clock + 50
  until clock >= target and #net == 0
end
local function cmd(line)
  local args = {}
  for w in line:gmatch('%S+') do args[#args + 1] = w end
  print('> /race ' .. line)
  cl.commands.race(0, args)
  pump(100)
end
local function moveTo(x, y)
  me.x, me.y = x + 0.0, y + 0.0
  pump(300)
end

-- 1. Make a race: start at 0,0 facing north; checkpoints north along y; 2 laps back at the start.
cmd('new Test Loop')
cmd('start')
moveTo(0, 200) cmd('cp')
moveTo(150, 300) cmd('cp')
moveTo(0, 0) cmd('cp')
cmd('laps 2')
cmd('save')
check(files['races.json'] ~= nil and files['races.json']:find('Test Loop') ~= nil, 'the race is saved on the server')
local saved = fakejson.decode(files['races.json'])['Test Loop']
check(saved and #saved.checkpoints == 3 and saved.laps == 2, 'it has 3 checkpoints and 2 laps')

-- 2. List, host with 2 AI, go.
cmd('list')
check(chatLines[#chatLines]:find('Test Loop') ~= nil, '/race list shows it')
cmd('host Test Loop 2 2 hard')
check(chatLines[#chatLines]:find('opened the race') ~= nil, '/race host opens it')
cmd('go')
pump(2000)
local aiCars, aiPeds, playerCar = 0, 0, nil
for h, e in pairs(ents) do
  if e.kind == 'veh' and e.model ~= 'sultan' then aiCars = aiCars + 1 end
  if e.kind == 'ped' and h ~= 1 then aiPeds = aiPeds + 1 end
  if e.model == 'sultan' then playerCar = h end
end
check(aiCars == 2 and aiPeds == 2, 'two AI racers (car + driver) are made')
check(playerCar ~= nil and inVehicle == playerCar, 'you on foot get a car and are put in it')
check(ents[playerCar].frozen == true, 'your car is frozen on the grid')
local blips = 0
for _, n in ipairs(natives) do if n.name == 'BLIP_ADD_FOR_COORDS' then blips = blips + 1 end end
check(blips >= 2, 'the next two checkpoints get blips')

-- 3. Countdown, then go: the AI are tasked.
pump(11000)
check(ents[playerCar].frozen == false, 'your car is released at GO')
local tasks = 0
for _, n in ipairs(natives) do if n.name == 'TASK_VEHICLE_DRIVE_TO_DESTINATION' then tasks = tasks + 1 end end
check(tasks == 2, 'each AI racer is given the first checkpoint')
local t = natives[#natives]
for i = #natives, 1, -1 do if natives[i].name == 'TASK_VEHICLE_DRIVE_TO_DESTINATION' then t = natives[i] break end end
check(#t.args == 10 and t.args[1].entity and t.args[2].entity and math.type(t.args[4]) == 'float' and t.args[5] == 0x104216,
  'the drive task has the scripts\' layout (ped, car, coord, float speed, style 0x104216, ...)')

-- 4. Drive the loop twice. Two laps of 3 checkpoints.
local route = { { 0, 200 }, { 150, 300 }, { 0, 0 }, { 0, 200 }, { 150, 300 }, { 0, 0 } }
for i, p in ipairs(route) do
  moveTo(p[1], p[2])
  pump(400)
end
check(chatLines[#chatLines]:find('finished in') ~= nil or table.concat(chatLines, '\n'):find('wins') ~= nil, 'you finish after 2 laps')

-- 5. Move the AI cars through too; the race ends when the grace time is up or all are in.
local stuckTasks = tasks
for _, p in ipairs(route) do
  for h, e in pairs(ents) do if e.kind == 'veh' and h ~= playerCar then e.pos.x, e.pos.y = p[1] + 0.0, p[2] + 0.0 e.speed = 20.0 end end
  pump(400)
end
pump(2000)
local all = table.concat(chatLines, '\n')
check(all:find('race over') ~= nil, 'the race ends once the AI are in too')
check(all:find('2%. AI') ~= nil and all:find('3%. AI') ~= nil, 'the AI racers are in the results with times')
check(all:find('1%. Gecko') ~= nil, 'you are first in the results')
local left = 0
for h, e in pairs(ents) do if h ~= 1 and h ~= playerCar then left = left + 1 end end
check(left == 0, 'the AI cars and drivers are deleted after the race')

-- 6. A stuck AI is re-tasked: new race, AI never moves.
cmd('host Test Loop 1 1 easy')
cmd('go')
pump(12000)
local before = 0
for _, n in ipairs(natives) do if n.name == 'TASK_VEHICLE_DRIVE_TO_DESTINATION' then before = before + 1 end end
pump(20000)
local after = 0
for _, n in ipairs(natives) do if n.name == 'TASK_VEHICLE_DRIVE_TO_DESTINATION' then after = after + 1 end end
check(after > before, 'a stuck AI racer is given its checkpoint again')
cmd('stop')
pump(1000)
check(table.concat(chatLines, '\n'):find('stopped by') ~= nil, '/race stop ends it')

-- 7. Removing a blip passes a pointer (REMOVE_BLIP takes the blip's address).
local rem
for _, n in ipairs(natives) do if n.name == 'REMOVE_BLIP' then rem = n end end
check(rem and type(rem.args[1]) == 'table' and rem.args[1].ptr ~= nil, 'REMOVE_BLIP gets a pointer, not the handle')

print(failures == 0 and 'ALL PASSED' or (failures .. ' FAILED'))
if failures > 0 then error('failures') end
