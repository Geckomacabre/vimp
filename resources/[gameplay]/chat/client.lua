-- chat (vimp), client. vimp's core owns the chat box (T opens it, lines fade on the HUD);
-- this resource gives scripts FiveM's chat events on top of it.

local function rgbOf(color)
  if type(color) == 'table' then
    return tonumber(color[1]) or 255, tonumber(color[2]) or 255, tonumber(color[3]) or 255
  end
  return 255, 255, 255
end

-- chat:addMessage({ color = {r, g, b}, args = { 'author', 'text' } }) or a string.
local function addMessage(msg)
  if type(msg) == 'string' then
    VimpAddChatLine('', msg, 255, 255, 255)
    return
  end
  if type(msg) ~= 'table' then return end
  local args = msg.args or {}
  local author, text
  if #args >= 2 then
    author, text = tostring(args[1]), table.concat(args, ' ', 2)
  else
    author, text = '', tostring(args[1] or msg.template or '')
  end
  local r, g, b = rgbOf(msg.color)
  VimpAddChatLine(author, text, r, g, b)
end

-- One handler for both: net events and local TriggerEvent reach the same handlers.
RegisterNetEvent('chat:addMessage', addMessage)

-- The older event: chatMessage(author, color, text).
RegisterNetEvent('chatMessage', function(author, color, text)
  local r, g, b = rgbOf(color)
  VimpAddChatLine(tostring(author or ''), tostring(text or ''), r, g, b)
end)

-- Suggestions and templates have no UI in the overlay: accepted, not shown.
RegisterNetEvent('chat:addSuggestion', function() end)
RegisterNetEvent('chat:addSuggestions', function() end)
RegisterNetEvent('chat:removeSuggestion', function() end)
RegisterNetEvent('chat:addTemplate', function() end)
RegisterNetEvent('chat:clear', function() end)

exports('addMessage', addMessage)
