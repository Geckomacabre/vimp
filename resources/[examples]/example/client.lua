-- example (vimp), client.

local score = 0

RegisterCommand('ping', function()
  TriggerServerEvent('example:ping', GetGameTimer())
end, false)

RegisterNetEvent('example:pong', function(sentAt, name)
  TriggerEvent('chat:addMessage', { args = { 'example', ('pong for %s in %d ms'):format(name, GetGameTimer() - sentAt) } })
end)

-- /car [model]: a networked vehicle spawned here (we own it; others see a replica).
RegisterCommand('car', function(_, args)
  local ped = PlayerPedId()
  local c = GetEntityCoords(ped)
  local veh = CreateVehicle(args[1] or 'buffalo', c.x + 3.0, c.y, c.z + 0.5, GetEntityHeading(ped), true, false)
  TriggerEvent('chat:addMessage', { args = { 'example', 'vehicle handle ' .. tostring(veh) } })
end, false)

-- /where: your position, as a spawn point line for a map file.
RegisterCommand('where', function()
  local ped = PlayerPedId()
  local c = GetEntityCoords(ped)
  local line = ("spawnpoint 'player' { x = %.2f, y = %.2f, z = %.2f, heading = %.1f }"):format(c.x, c.y, c.z, GetEntityHeading(ped))
  print(line)
  TriggerEvent('chat:addMessage', { args = { 'where', line } })
end, false)

-- /score: bumps your replicated player state; the server tracks the best.
RegisterCommand('score', function()
  score = score + 1
  LocalPlayer.state:set('score', score, true)
end, false)

AddStateBagChangeHandler('topScore', 'global', function(_, _, value)
  if value then
    TriggerEvent('chat:addMessage', { args = { 'example', ('top score %d by %s'):format(value, GlobalState.topPlayer or '?') } })
  end
end)

-- /panel: the NUI-lite page (arrows move, Enter picks, Escape closes).
RegisterCommand('panel', function()
  SetNuiFocus(true, true)
  SendNUIMessage({ action = 'open', players = #GetActivePlayers(), top = GlobalState.topScore or 0 })
end, false)

RegisterNUICallback('pick', function(data, cb)
  if data.item == 'ping' then ExecuteCommand('ping') end
  if data.item == 'score' then ExecuteCommand('score') end
  if data.item == 'where' then ExecuteCommand('where') end
  cb({ ok = true })
end)

RegisterNUICallback('close', function(_, cb)
  SetNuiFocus(false, false)
  cb('ok')
end)
