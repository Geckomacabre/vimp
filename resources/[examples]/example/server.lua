-- example (vimp), server.

-- A net event with a reply.
RegisterNetEvent('example:ping', function(sentAt)
  local src = source
  TriggerClientEvent('example:pong', src, sentAt, GetPlayerName(src))
end)

-- A server-made vehicle: networked, owned by whoever is nearest (the ownership pass).
RegisterCommand('servercar', function(src, args)
  local model = args[1] or 'buffalo'
  local ped = GetPlayerPed(src)
  if ped == 0 then return end
  local c = GetEntityCoords(ped)
  local veh = CreateVehicle(model, c.x + 4.0, c.y, c.z, GetEntityHeading(ped), true, true)
  Entity(veh).state.spawnedBy = GetPlayerName(src)
  TriggerClientEvent('chat:addMessage', src, { args = { 'example', ('server vehicle %s: net id %d'):format(model, veh) } })
end, false)

-- Player state bags: each client reports its score; the server keeps a leader.
AddStateBagChangeHandler('score', nil, function(bagName, key, value)
  local id = GetPlayerFromStateBagName(bagName)
  if id ~= 0 and type(value) == 'number' and value > (GlobalState.topScore or 0) then
    -- The name first: clients' topScore handlers read it.
    GlobalState.topPlayer = GetPlayerName(id)
    GlobalState.topScore = value
  end
end)

exports('hello', function(name) return 'hello, ' .. tostring(name) end)
