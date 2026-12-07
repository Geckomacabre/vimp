-- mapmanager (vimp), client: runs a map resource's map files (`map 'spawns.lua'` in its
-- manifest). In a map file `spawnpoint 'model' { x = .., y = .., z = .., heading = .. }`
-- adds a spawn point (spawnmanager) and `vehicle_generator` is ignored (not in vimp yet).

local loaded = {}

local function runMapFiles(res)
  if loaded[res] then return end
  loaded[res] = {}
  local n = GetNumResourceMetadata(res, 'map')
  for i = 0, n - 1 do
    local file = GetResourceMetadata(res, 'map', i)
    local src = file and LoadResourceFile(res, file)
    if src then
      local env = setmetatable({
        spawnpoint = function(model)
          return function(t)
            t.model = model
            local id = exports.spawnmanager:addSpawnPoint(t)
            table.insert(loaded[res], id)
          end
        end,
        vehicle_generator = function() return function() end end,
        math = math, string = string, table = table, pairs = pairs, ipairs = ipairs,
      }, { __index = function() return function() return function() end end end })
      local chunk, err = load(src, '@' .. res .. '/' .. file, 't', env)
      if chunk then
        local ok, e = pcall(chunk)
        if not ok then print('mapmanager: ' .. tostring(e)) end
      else
        print('mapmanager: ' .. tostring(err))
      end
    end
  end
  TriggerEvent('onClientMapStart', res)
end

AddEventHandler('onClientResourceStart', function(res)
  local t = MapManager.typeOf(res)
  if t == 'map' then
    runMapFiles(res)
  elseif t == 'gametype' then
    TriggerEvent('onClientGameTypeStart', res)
  end
end)

AddEventHandler('onClientResourceStop', function(res)
  if loaded[res] then
    for _, id in ipairs(loaded[res]) do exports.spawnmanager:removeSpawnPoint(id) end
    loaded[res] = nil
    TriggerEvent('onClientMapStop', res)
  end
end)

-- Resources that were already running when mapmanager started.
CreateThread(function()
  for i = 0, GetNumResources() - 1 do
    local r = GetResourceByFindIndex(i)
    if r and r ~= GetCurrentResourceName() and GetResourceState(r) == 'started' then
      local t = MapManager.typeOf(r)
      if t == 'map' then runMapFiles(r) elseif t == 'gametype' then TriggerEvent('onClientGameTypeStart', r) end
    end
  end
end)

RegisterNetEvent('mapmanager:gametype', function() end)
RegisterNetEvent('mapmanager:map', function() end)
