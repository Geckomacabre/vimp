-- mapmanager (vimp), server: tracks the running gametype and map, starts/stops them and
-- tells clients. A gametype is a resource with `resource_type 'gametype' { name = '...' }`,
-- a map one with `resource_type 'map' { gameTypes = { ['basic-gamemode'] = true } }`.

local currentGameType, currentMap = nil, nil

local function supports(map, gametype)
  local extra = MapManager.extraOf(map)
  if type(extra.gameTypes) ~= 'table' then return true end
  return extra.gameTypes[gametype] == true
end

AddEventHandler('onResourceStarting', function(res)
  local t = MapManager.typeOf(res)
  if t == 'map' and currentGameType and not supports(res, currentGameType) then
    print(('mapmanager: map %s does not support gametype %s: not started'):format(res, currentGameType))
    CancelEvent()
  end
end)

AddEventHandler('onResourceStart', function(res)
  local t = MapManager.typeOf(res)
  if t == 'gametype' then
    if currentGameType and currentGameType ~= res then StopResource(currentGameType) end
    currentGameType = res
    local name = MapManager.extraOf(res).name or res
    GlobalState.gametype = name
    TriggerEvent('onGameTypeStart', res)
    TriggerClientEvent('mapmanager:gametype', -1, res)
  elseif t == 'map' then
    if currentMap and currentMap ~= res then StopResource(currentMap) end
    currentMap = res
    GlobalState.mapname = res
    TriggerEvent('onMapStart', res)
    TriggerClientEvent('mapmanager:map', -1, res)
  end
end)

AddEventHandler('onResourceStop', function(res)
  if res == currentGameType then
    currentGameType = nil
    GlobalState.gametype = nil
    TriggerEvent('onGameTypeStop', res)
  elseif res == currentMap then
    currentMap = nil
    GlobalState.mapname = nil
    TriggerEvent('onMapStop', res)
  end
end)

exports('getCurrentGameType', function() return currentGameType end)
exports('getCurrentMap', function() return currentMap end)
exports('changeGameType', function(gt) if currentGameType ~= gt then StartResource(gt) end end)
exports('changeMap', function(map) if currentMap ~= map then StartResource(map) end end)
exports('doesMapSupportGameType', function(gt, map) return supports(map, gt) end)
exports('getMaps', function()
  local maps = {}
  for i = 0, GetNumResources() - 1 do
    local r = GetResourceByFindIndex(i)
    if r and MapManager.typeOf(r) == 'map' then maps[#maps + 1] = r end
  end
  return maps
end)

RegisterCommand('gametype', function(_, args) if args[1] then StartResource(args[1]) end end, true)
RegisterCommand('map', function(_, args) if args[1] then StartResource(args[1]) end end, true)
