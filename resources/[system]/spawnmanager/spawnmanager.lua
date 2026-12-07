-- spawnmanager (vimp): spawn points, spawnPlayer, auto-respawn after death.
-- The exports follow FiveM's spawnmanager so gamemodes written for it work.
-- With no spawn points the player stays where the game put them.

local spawnPoints = {}
local nextId = 1
local autoSpawn = false
local autoSpawnCallback = nil
local spawnLock = false
local spawned = false

local function addSpawnPoint(sp)
  if type(sp) ~= 'table' or not tonumber(sp.x) or not tonumber(sp.y) or not tonumber(sp.z) then
    error('addSpawnPoint: needs x, y and z')
  end
  local id = nextId
  nextId = nextId + 1
  spawnPoints[#spawnPoints + 1] = {
    idx = id,
    x = sp.x + 0.0, y = sp.y + 0.0, z = sp.z + 0.0,
    heading = (sp.heading or 0) + 0.0,
    model = sp.model,
  }
  return id
end

local function removeSpawnPoint(id)
  for i = #spawnPoints, 1, -1 do
    if spawnPoints[i].idx == id then table.remove(spawnPoints, i) end
  end
end

local function loadSpawns(text)
  local data = json.decode(text)
  if type(data) ~= 'table' or type(data.spawns) ~= 'table' then error('loadSpawns: expected {"spawns": [...]}') end
  for _, sp in ipairs(data.spawns) do addSpawnPoint(sp) end
end

local function pickSpawn(index)
  if type(index) == 'table' then return index end
  if #spawnPoints == 0 then return nil end
  if index then
    for _, sp in ipairs(spawnPoints) do if sp.idx == index then return sp end end
  end
  return spawnPoints[math.random(1, #spawnPoints)]
end

-- spawnPlayer(spawnIdx or spawn table, callback(spawn))
local function spawnPlayer(spawnIdx, cb)
  if spawnLock then return end
  spawnLock = true
  local sp = pickSpawn(spawnIdx)
  local ped = PlayerPedId()
  if not sp then
    -- No spawn points: spawn in place.
    local c = GetEntityCoords(ped)
    sp = { x = c.x, y = c.y, z = c.z, heading = GetEntityHeading(ped) }
  else
    SetEntityCoords(ped, sp.x, sp.y, sp.z)
  end
  spawned = true
  spawnLock = false
  TriggerEvent('playerSpawned', sp)
  if cb then cb(sp) end
end

exports('addSpawnPoint', addSpawnPoint)
exports('removeSpawnPoint', removeSpawnPoint)
exports('loadSpawns', loadSpawns)
exports('spawnPlayer', spawnPlayer)
exports('setAutoSpawn', function(on) autoSpawn = on and true or false end)
exports('setAutoSpawnCallback', function(cb) autoSpawnCallback = cb end)
exports('forceRespawn', function() spawnLock = false spawned = false end)
exports('getSpawnPoints', function() return spawnPoints end)

-- Death: the IS_ENTITY_DEAD native, when this game build's table has it.
local function isDead(ped)
  local ok, dead = pcall(function() return IsEntityDead and IsEntityDead(ped) end)
  return ok and dead == true
end

CreateThread(function()
  local deadSince = nil
  while true do
    Wait(250)
    if autoSpawn then
      local ped = PlayerPedId()
      if not spawned then
        if autoSpawnCallback then autoSpawnCallback() else spawnPlayer() end
      elseif ped ~= 0 and isDead(ped) then
        deadSince = deadSince or GetGameTimer()
        -- The game respawns the player itself; we move them to a spawn point after.
        if GetGameTimer() - deadSince > 2000 then
          deadSince = nil
          spawned = false
        end
      end
    end
  end
end)
