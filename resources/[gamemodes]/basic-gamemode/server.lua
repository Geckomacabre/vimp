-- basic-gamemode (vimp): freeroam. Greets players and keeps a join count in GlobalState.

AddEventHandler('playerJoining', function()
  local src = source
  GlobalState.joins = (GlobalState.joins or 0) + 1
  TriggerClientEvent('chat:addMessage', -1, {
    color = { 120, 200, 255 },
    args = { 'server', ('%s joined (%d players)'):format(GetPlayerName(src), #GetPlayers()) },
  })
end)

AddEventHandler('playerDropped', function(reason)
  TriggerClientEvent('chat:addMessage', -1, {
    color = { 160, 160, 160 },
    args = { 'server', ('%s left (%s)'):format(GetPlayerName(source) or '?', reason) },
  })
end)
