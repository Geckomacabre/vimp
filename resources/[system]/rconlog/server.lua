-- rconlog (vimp): one JSON line per join, drop and chat message on the server console (and
-- so in rcon replies), and an `rconlog` command listing the players as JSON.

local function log(t)
  print('RCONLOG ' .. json.encode(t))
end

AddEventHandler('playerJoining', function()
  log({ msgType = 'playerActivated', netID = source, name = GetPlayerName(source) })
end)

AddEventHandler('playerDropped', function(reason)
  log({ msgType = 'playerDropped', netID = source, name = GetPlayerName(source), reason = reason })
end)

AddEventHandler('chatMessage', function(src, author, text)
  log({ msgType = 'chatMessage', netID = src, name = author, message = text, guid = GetPlayerIdentifier(src, 0) })
end)

RegisterCommand('rconlog', function(src)
  if src ~= 0 then return end
  local players = {}
  for _, id in ipairs(GetPlayers()) do
    players[#players + 1] = { id = tonumber(id), name = GetPlayerName(id), ping = GetPlayerPing(id) }
  end
  log({ msgType = 'players', players = players })
end, true)
