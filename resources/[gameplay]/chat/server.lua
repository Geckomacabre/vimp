-- chat (vimp), server: FiveM's chat API for server scripts. Player messages go through the
-- core (which raises the cancellable `chatMessage` event first); this adds the events and
-- exports scripts use to talk to players.

RegisterNetEvent('chat:addMessage') -- (client-bound; listed for completeness)

-- exports.chat:addMessage(target, { color = {r,g,b}, args = { 'author', 'text' } })
exports('addMessage', function(target, msg)
  TriggerClientEvent('chat:addMessage', target or -1, msg)
end)

-- Messages typed by players, sent to everyone with the author's name (when nobody cancelled).
-- The core broadcasts them already; this handler only logs for the console.
AddEventHandler('chatMessage', function(src, author, text)
  print(('%s: %s'):format(author, text))
end)

