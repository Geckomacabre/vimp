-- playernames (vimp), client: names over nearby players' heads.
--
-- Drawn with the host's UI_DRAW_TEXT (Larp's Script Hook VI draws it on its overlay) at the
-- point GET_SCREEN_COORD_FROM_WORLD_COORD gives, when this game's native table has that
-- native; otherwise only the list below is kept (exports.playernames:getNearby()), which other
-- scripts can show.

local nearby = {}
local range = 80.0
local enabled = true

local function canProject()
  local ok, f = pcall(function() return GetScreenCoordFromWorldCoord end)
  return ok and f ~= nil
end

-- The list, twice a second.
CreateThread(function()
  while true do
    Wait(500)
    local me = PlayerPedId()
    local list = {}
    if me ~= 0 then
      local myPos = GetEntityCoords(me)
      for _, id in ipairs(GetActivePlayers()) do
        if id ~= PlayerId() then
          local ped = GetPlayerPed(id)
          if ped ~= 0 then
            local d = #(GetEntityCoords(ped) - myPos)
            if d <= range then
              list[#list + 1] = { id = id, ped = ped, name = GetPlayerName(id), distance = math.floor(d) }
            end
          end
        end
      end
    end
    table.sort(list, function(a, b) return a.distance < b.distance end)
    nearby = list
  end
end)

-- The tags, every frame.
CreateThread(function()
  local project = canProject()
  while true do
    Wait(0)
    if project and enabled then
      for _, p in ipairs(nearby) do
        local c = GetEntityCoords(p.ped)
        local onScreen, x, y = GetScreenCoordFromWorldCoord(vector3(c.x, c.y, c.z + 1.1), Citizen.PointerValueFloat(), Citizen.PointerValueFloat())
        if onScreen then
          local scale = math.max(0.25, 0.45 - p.distance / 400.0)
          -- UI_DRAW_TEXT(text, x, y, scale, font, 0xRRGGBBAA, align 1 = centre)
          Citizen.InvokeNative('UI_DRAW_TEXT', p.name, x + 0.0, y + 0.0, scale + 0.0, 0, 0xFFFFFFE6, 1)
        end
      end
    end
  end
end)

exports('getNearby', function() return nearby end)
exports('setRange', function(m) range = tonumber(m) or range end)
exports('setEnabled', function(on) enabled = on and true or false end)
