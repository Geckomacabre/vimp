-- example's NUI-lite page. Runs in the resource's client state with a small API:
--   Render(rows)            -- rows: { text=, value=, tone=, selected=, head=, title=, rule= }
--   PostCallback(name, data) -- like fetch('https://<resource>/<name>') from an HTML page
--   SetFocus(on)
-- and these handlers: OnMessage(msg) for SendNUIMessage, OnKey(name) while focused.

local items = { 'ping', 'score', 'where', 'close' }
local sel = 1
local info = {}
local open = false

local function draw()
  if not open then Render(nil) return end
  local rows = {
    { text = 'vimp example', head = true },
    { text = 'players', value = tostring(info.players or 0) },
    { text = 'top score', value = tostring(info.top or 0) },
    { rule = true },
  }
  for i, it in ipairs(items) do
    rows[#rows + 1] = { text = it, selected = (i == sel) }
  end
  Render(rows)
end

function OnMessage(msg)
  if msg.action == 'open' then
    open = true
    info.players, info.top = msg.players, msg.top
    sel = 1
  elseif msg.callback == 'close' then
    open = false
  end
  draw()
end

function OnKey(k)
  if not open then return end
  if k == 'up' then sel = (sel - 2) % #items + 1
  elseif k == 'down' then sel = sel % #items + 1
  elseif k == 'escape' or k == 'back' then PostCallback('close', {})
  elseif k == 'enter' then
    if items[sel] == 'close' then PostCallback('close', {}) else PostCallback('pick', { item = items[sel] }) end
  end
  draw()
end
