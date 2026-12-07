-- sessionmanager (vimp). vimp's server already hosts the session (FiveM's sessionmanager
-- exists for its host-migration events); this one keeps a session list scripts can read and
-- answers the old hostingSession events so resources that send them do not wait forever.

local session = {}

AddEventHandler('playerJoining', function()
  local src = source
  session[src] = { name = GetPlayerName(src), since = os.time() }
  GlobalState.sessionPlayers = (GlobalState.sessionPlayers or 0) + 1
end)

AddEventHandler('playerDropped', function()
  local src = source
  if session[src] then
    session[src] = nil
    GlobalState.sessionPlayers = math.max(0, (GlobalState.sessionPlayers or 1) - 1)
  end
end)

RegisterNetEvent('hostingSession', function()
  TriggerClientEvent('sessionHostResult', source, 'free')
end)
RegisterNetEvent('hostedSession', function() end)

exports('getSession', function() return session end)

RegisterCommand('session', function(src)
  if src ~= 0 then return end
  for id, p in pairs(session) do
    print(('[%d] %s, %d s'):format(id, p.name or '?', os.time() - p.since))
  end
end, true)
