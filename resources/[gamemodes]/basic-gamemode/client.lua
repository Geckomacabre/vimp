-- basic-gamemode (vimp), client: auto-spawn on (spawnmanager), a welcome line on first spawn.

local greeted = false

AddEventHandler('onClientGameTypeStart', function()
  exports.spawnmanager:setAutoSpawn(true)
end)

-- In case mapmanager started us before this handler existed.
CreateThread(function()
  Wait(0)
  exports.spawnmanager:setAutoSpawn(true)
end)

AddEventHandler('playerSpawned', function()
  if not greeted then
    greeted = true
    TriggerEvent('chat:addMessage', { color = { 120, 200, 255 }, args = { 'freeroam', 'Welcome. T to chat, F7 for the vimp menu.' } })
  end
end)
