-- hardcap (vimp): refuse a player when the server is full (sv_maxclients).
-- vimp's core refuses too; this keeps the FiveM resource's behaviour (and its message)
-- for setups that lower the cap at run time with `set sv_maxclients`.

local playerCount = 0
local list = {}

AddEventHandler('playerJoining', function()
  if not list[source] then
    list[source] = true
    playerCount = playerCount + 1
  end
end)

AddEventHandler('playerDropped', function()
  if list[source] then
    list[source] = nil
    playerCount = playerCount - 1
  end
end)

AddEventHandler('playerConnecting', function(name, setReason)
  local cap = GetConvarInt('sv_maxclients', 32)
  if playerCount >= cap then
    print(('hardcap: %s refused, %d/%d players'):format(tostring(name), playerCount, cap))
    setReason(('This server is full (past %d players).'):format(cap))
    CancelEvent()
  end
end)
