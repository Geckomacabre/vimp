-- playerblips (vimp), client: a map blip on every other player, like FiveM's player blips.
--
-- The blip is the game's own companion blip, attached to the player's ped, so it follows them by itself:
-- BLIP_ADD_FOR_ENTITY(style, entity, 0xEA2BE367, 0, 16 zero bytes, 1) as 64 script calls make it with
-- 0x811F9939 = joaat "blip_style_buddy" the game's scripts. REMOVE_BLIP takes the blip's
-- address (as in races). A ped remade (model change, respawn) gets a new blip.
--
-- /blips toggles them on this game.

local N = Citizen.InvokeNative
local E = Citizen.Entity

local STYLE_BUDDY = 0x811F9939
local blips = {}   -- player id -> { ped = ped, blip = handle }
local enabled = true
local reported = false

local function add(ped)
  local ok, b = pcall(N, 'BLIP_ADD_FOR_ENTITY', STYLE_BUDDY, E(ped), 0xEA2BE367, 0, 0, 0, 1, Citizen.ResultAsLong())
  if not ok or not b or b == 0 then
    if not reported then
      print(('playerblips: the game made no blip (%s)'):format(tostring(b)))
      reported = true
    end
    return nil
  end
  if not reported then
    print(('playerblips: blip %s on a player'):format(tostring(b)))
    reported = true
  end
  return b
end

local function remove(b)
  if b and b ~= 0 then pcall(N, 'REMOVE_BLIP', Citizen.PointerValueIntInitialized(b)) end
end

local function clear()
  for id, e in pairs(blips) do
    remove(e.blip)
    blips[id] = nil
  end
end

CreateThread(function()
  while true do
    Wait(1000)
    if enabled then
      local seen = {}
      for _, id in ipairs(GetActivePlayers()) do
        if id ~= PlayerId() then
          local ped = GetPlayerPed(id)
          if ped ~= 0 then
            seen[id] = true
            local e = blips[id]
            if e and e.ped ~= ped then
              remove(e.blip)
              e = nil
              blips[id] = nil
            end
            if not e then
              local b = add(ped)
              if b then blips[id] = { ped = ped, blip = b } end
            end
          end
        end
      end
      for id, e in pairs(blips) do
        if not seen[id] then
          remove(e.blip)
          blips[id] = nil
        end
      end
    end
  end
end)

RegisterCommand('blips', function()
  enabled = not enabled
  if not enabled then clear() end
  TriggerEvent('chat:addMessage', { args = { 'playerblips', enabled and 'player blips on' or 'player blips off' } })
end, false)

AddEventHandler('onResourceStop', function(name)
  if name == GetCurrentResourceName() then clear() end
end)
